use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::executor::{Callback, Executor};

const SOURCE: &str = concat!(
    include_str!("model-stream.mjs"),
    "\n",
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("model.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

pub struct CompatModelWorker(Executor);

impl CompatModelWorker {
    pub async fn open(
        installation: &Path,
        home: Option<&Path>,
        credential: Option<&OsStr>,
        config: Value,
    ) -> io::Result<Self> {
        Executor::open_model_source(SOURCE, installation, false, home, credential, config)
            .await
            .map(Self)
    }

    pub async fn open_desktop(
        executable: &Path,
        home: &Path,
        credential: Option<&OsStr>,
        config: Value,
    ) -> io::Result<Self> {
        Executor::open_model_source(SOURCE, executable, true, Some(home), credential, config)
            .await
            .map(Self)
    }

    pub async fn metadata(&self) -> io::Result<Value> {
        self.0.request("model/info", Value::Null).await
    }

    pub async fn catalog(&self) -> io::Result<Value> {
        self.0.request("model/catalog", Value::Null).await
    }

    pub async fn stream(&self, request: Value, callback: &mut Callback<'_>) -> io::Result<Value> {
        let mut receive = |operation: &str, payload: Value| match (operation, payload) {
            ("model/deltas", Value::Array(deltas)) if !deltas.is_empty() => {
                for delta in deltas {
                    callback("model/delta", delta)?;
                }
                Ok(Value::Null)
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid model delta batch",
            )),
        };
        self.0
            .request_payload_with_timeout(
                "model/stream",
                request,
                Some(&mut receive),
                Duration::from_secs(300),
            )
            .await
    }

    pub async fn close(&self) {
        self.0.stop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const STREAM_TEST: &str = concat!(
        include_str!("model-stream.mjs"),
        "\n",
        include_str!("executor-protocol.mjs"),
        "\n",
        include_str!("executor-mux.mjs"),
        r#"
        import assert from 'node:assert/strict';
        await serveExecutor(async (operation, args, callHost) => {
          if (operation === 'hello') return { dsh: '0.2.2-rc.5', cordis: '4.1.0' };
          assert.equal(operation, 'model/stream');
          const abort = new AbortController();
          let receipts = 0;
          let closed = false;
          let confirmSparse;
          const sparse = new Promise(resolve => { confirmSparse = resolve; });
          async function* source() {
            try {
              yield { type: 'text-delta', index: 0, text: 'first' };
              assert.equal(receipts, 1, 'the first delta must be sent before reading on');
              yield { type: 'tool-call-delta', index: 1, argumentsDelta: '{' };
              let timeout;
              try {
                await Promise.race([sparse, new Promise((_, reject) => {
                  timeout = setTimeout(() => reject(Error('idle producer batch never flushed')), 1000);
                })]);
              } finally {
                clearTimeout(timeout);
              }
              for (let index = 2; index < 1002; index++) {
                yield { type: 'reasoning-delta', index, text: 'ordered' };
              }
              yield { type: 'block-end', index: 1002, block: { id: 'tool', arguments: {} } };
              if (args.fail) throw Error('simulated provider interruption');
            } finally {
              closed = true;
            }
          }
          try {
            await sendModelDeltas(source(), abort, async (op, batch) => {
              assert.equal(op, 'model/deltas');
              assert.ok(batch.length <= 32);
              await callHost(op, batch);
              receipts++;
              if (receipts === 2) confirmSparse();
            }, delta => delta);
          } catch (error) {
            assert.ok(closed);
            assert.ok(abort.signal.aborted);
            throw error;
          }
          assert.ok(closed);
          return receipts;
        }, () => {});
        "#
    );

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn model_stream_flushes_first_delta_and_delivers_the_tail_in_order() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let worker = CompatModelWorker(
                Executor::open_model_source(
                    STREAM_TEST,
                    Path::new("."),
                    false,
                    None,
                    None,
                    Value::Null,
                )
                .await
                .unwrap(),
            );
            for fail in [false, true] {
                let mut indexes = Vec::new();
                let mut kinds = Vec::new();
                let result = worker
                    .stream(json!({"fail": fail}), &mut |operation, delta| {
                        assert_eq!(operation, "model/delta");
                        indexes.push(delta["index"].as_u64().unwrap());
                        kinds.push(delta["type"].as_str().unwrap().to_owned());
                        Ok(Value::Null)
                    })
                    .await;
                if fail {
                    assert!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("provider interruption")
                    );
                } else {
                    let receipts = result.unwrap().as_u64().unwrap();
                    assert!(receipts < 100, "1003 deltas took {receipts} receipts");
                }
                assert_eq!(indexes, (0..1003).collect::<Vec<_>>());
                assert_eq!(kinds[0], "text-delta");
                assert_eq!(kinds[1], "tool-call-delta");
                assert_eq!(kinds[1002], "block-end");
            }
            worker.close().await;
        });
    }
}
