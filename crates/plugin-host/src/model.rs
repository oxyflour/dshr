use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::executor::{Callback, Executor};

const SOURCE: &str = concat!(
    include_str!("model-stream.mjs"),
    "\n",
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("model-session.mjs"),
    "\n",
    include_str!("model.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

pub struct CompatModelWorker(Backend);

enum Backend {
    Cli(Box<Executor>),
    Desktop(ModelLease),
}

struct ModelLease {
    host: std::sync::Arc<crate::desktop_shared::DesktopShared>,
    token: u64,
    closed: std::sync::atomic::AtomicBool,
}

impl Drop for ModelLease {
    fn drop(&mut self) {
        if !self.closed.load(std::sync::atomic::Ordering::Acquire) {
            self.host
                .clone()
                .dispose("model/close", json!({"token":self.token}));
        }
    }
}

impl CompatModelWorker {
    pub async fn open(
        installation: &Path,
        home: Option<&Path>,
        credential: Option<&OsStr>,
        config: Value,
    ) -> io::Result<Self> {
        let cli =
            Executor::open_model_source(SOURCE, installation, home, credential, config).await?;
        Ok(Self(Backend::Cli(Box::new(cli))))
    }

    pub async fn open_desktop(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        credential: Option<&OsStr>,
        config: Value,
    ) -> io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let key = credential
            .map(|value| value.to_str().ok_or(io::ErrorKind::InvalidInput))
            .transpose()?;
        let lease = ModelLease {
            host: owner.acquire(executable, home).await?,
            token: NEXT.fetch_add(1, Ordering::Relaxed),
            closed: Default::default(),
        };
        // Only the selected adapter receives the inherited value. Never change
        // the shared process environment or include the key in an error.
        let mut args = json!({"token":lease.token, "credential":key});
        args["input"] = config;
        if lease.host.request("model/open", args).await? != true {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self(Backend::Desktop(lease)))
    }

    async fn read(&self, op: &'static str) -> io::Result<Value> {
        match &self.0 {
            Backend::Cli(worker) => worker.request(op, Value::Null).await,
            Backend::Desktop(lease) => lease.host.request(op, json!({"token":lease.token})).await,
        }
    }

    pub async fn metadata(&self) -> io::Result<Value> {
        self.read("model/info").await
    }

    pub async fn catalog(&self) -> io::Result<Value> {
        self.read("model/catalog").await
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
        let timeout = Duration::from_secs(300);
        match &self.0 {
            Backend::Cli(worker) => {
                worker
                    .request_payload_with_timeout(
                        "model/stream",
                        request,
                        Some(&mut receive),
                        timeout,
                    )
                    .await
            }
            Backend::Desktop(lease) => {
                let mut args = json!({"token":lease.token});
                args["input"] = request;
                lease
                    .host
                    .request_with_callback("model/stream", args, timeout, &mut receive)
                    .await
            }
        }
    }

    pub async fn close(&self) {
        match &self.0 {
            Backend::Cli(worker) => worker.stop().await,
            Backend::Desktop(lease) => {
                if lease
                    .host
                    .request("model/close", json!({"token":lease.token}))
                    .await
                    .is_ok()
                {
                    lease
                        .closed
                        .store(true, std::sync::atomic::Ordering::Release);
                }
            }
        }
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
          if (operation === 'hello') return { dsh: '0.3.0-rc.1', cordis: '4.2.0' };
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
            let worker = CompatModelWorker(Backend::Cli(Box::new(
                Executor::open_model_source(STREAM_TEST, Path::new("."), None, None, Value::Null)
                    .await
                    .unwrap(),
            )));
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
