use std::error::Error;
use std::time::{Duration, Instant};

use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientConfig, ProtocolVersion};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, PeerRequestOptions};
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::{Value, json};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let endpoint = args.next().ok_or("missing fixture URL")?;
    let cancel = args.next().as_deref() == Some("--cancel");
    let started = Instant::now();
    let report = tokio::time::timeout(Duration::from_secs(10), async {
        let client = ClientConfig::default()
            .serve_with_lifecycle(
                StreamableHttpClientTransport::from_uri(endpoint),
                ClientLifecycleMode::Auto {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                    legacy_version: Some(ProtocolVersion::V_2025_11_25),
                },
            )
            .await?;
        let ready = started.elapsed().as_secs_f64() * 1000.0;
        let tools = client.list_all_tools().await?;
        let discovered = started.elapsed().as_secs_f64() * 1000.0;
        let arguments = json!({"text":"probe Unicode 测试"});
        let params = CallToolRequestParams::new("echo")
            .with_arguments(arguments.as_object().expect("fixture arguments").clone());
        let call = if cancel {
            let pending = client
                .send_cancellable_request(
                    CallToolRequest::new(params).into(),
                    PeerRequestOptions::no_options(),
                )
                .await?;
            tokio::time::sleep(Duration::from_millis(150)).await;
            pending.cancel(Some("fixture cancelled".into())).await?;
            Value::Null
        } else {
            serde_json::to_value(client.call_tool(params).await?)?
        };
        let settled = started.elapsed().as_secs_f64() * 1000.0;
        client.cancel().await?;
        Ok::<_, Box<dyn Error>>(json!({
            "connectMs":ready, "discoverMs":discovered, "callMs":settled - discovered,
            "tools":tools, "result":call, "cancelRequested":cancel,
            "closeMs":started.elapsed().as_secs_f64()*1000.0 - settled,
        }))
    })
    .await??;
    println!("{report}");
    Ok(())
}
