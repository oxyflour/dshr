use super::js_error;
use async_channel::{Receiver, Sender};
use futures_util::{SinkExt, StreamExt};
use rquickjs::{CatchResultExt, Context, Ctx, Function, Runtime};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    io,
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, task::JoinHandle};
use tokio_tungstenite::{
    client_async,
    tungstenite::{Message, client::IntoClientRequest},
};

type Command = (u32, String, String);
const MAX_FRAME: usize = 512 * 1024;

// Guest contexts have no Rust callbacks or references to the parent globals.
// Requests are processed outside the parent Context::with guard on the same JS thread.
pub(super) struct Bridge {
    queue: Rc<RefCell<VecDeque<Command>>>,
    guests: HashMap<u32, Context>,
    streams: HashMap<u32, JoinHandle<()>>,
    events: Sender<(u32, String)>,
    pub(super) incoming: Receiver<(u32, String)>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        for stream in self.streams.values() {
            stream.abort();
        }
    }
}

impl Bridge {
    pub(super) fn new() -> Self {
        let (events, incoming) = async_channel::bounded(16);
        Self {
            queue: Default::default(),
            guests: Default::default(),
            streams: Default::default(),
            events,
            incoming,
        }
    }

    pub(super) fn install(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
        let queue = self.queue.clone();
        ctx.globals().set(
            "dshrGuest",
            Function::new(ctx.clone(), move |id: u32, kind: String, data: String| {
                queue.borrow_mut().push_back((id, kind, data));
            })?,
        )?;
        let queue = self.queue.clone();
        ctx.globals().set(
            "dshrStream",
            Function::new(ctx.clone(), move |id: u32, data: String| {
                queue.borrow_mut().push_back((id, "stream".into(), data));
            })?,
        )
    }

    pub(super) fn next(&self) -> Option<Command> {
        self.queue.borrow_mut().pop_front()
    }

    pub(super) fn execute(
        &mut self,
        runtime: &Runtime,
        deadline: &Cell<Instant>,
        (id, kind, data): Command,
    ) -> Option<(u32, String)> {
        if kind == "stream" {
            if let Some(task) = self.streams.remove(&id) {
                task.abort();
            }
            if !data.is_empty() {
                let events = self.events.clone();
                self.streams.insert(
                    id,
                    tokio::task::spawn_local(async move {
                        let _ = subscribe(id, &data, &events).await;
                        let _ = events.send((id, String::new())).await;
                    }),
                );
            }
            return None;
        }
        if kind == "close" {
            self.guests.remove(&id);
            return None;
        }
        let result = (|| -> io::Result<String> {
            if kind == "open" {
                let context = Context::full(runtime).map_err(js_error)?;
                for source in serde_json::from_str::<Vec<String>>(&data)? {
                    deadline.set(Instant::now() + Duration::from_millis(500));
                    context.with(|ctx| ctx.eval::<(), _>(source).catch(&ctx).map_err(js_error))?;
                }
                self.guests.insert(id, context);
                return Ok("[]".into());
            }
            let Some(context) = self.guests.get(&id) else {
                return Ok("[]".into());
            };
            if data.len() > MAX_FRAME {
                return Err(io::Error::other("Cordis Client request is too large"));
            }
            deadline.set(Instant::now() + Duration::from_millis(100));
            let encoded = context.with(|ctx| {
                let invoke = || -> rquickjs::Result<String> {
                    let globals = ctx.globals();
                    if kind == "tick" {
                        globals
                            .get::<_, Function>("dshrCordisTick")?
                            .call::<_, ()>(())?;
                    } else {
                        globals
                            .get::<_, Function>("dshrCordisReceive")?
                            .call::<_, ()>((data,))?;
                    }
                    ctx.drain_jobs()
                        .map_err(|_| rquickjs::Error::new_into_js("Cordis", "job"))?;
                    globals.get::<_, Function>("dshrCordisDrain")?.call(())
                };
                invoke().catch(&ctx).map_err(js_error)
            })?;
            if encoded.len() > MAX_FRAME || !serde_json::from_str::<Value>(&encoded)?.is_array() {
                return Err(io::Error::other("Invalid Cordis Client frame"));
            }
            Ok(encoded)
        })();
        let result = if Instant::now() >= deadline.get() {
            Err(io::Error::other("Cordis Client execution timed out"))
        } else {
            result
        };
        match result {
            Ok(encoded) if encoded == "[]" => None,
            Ok(encoded) => Some((id, encoded)),
            Err(error) => {
                self.guests.remove(&id);
                Some((
                    id,
                    json!([{"kind":"runtimeError","text":error.to_string()}]).to_string(),
                ))
            }
        }
    }
}

// Only the fixed read-only projection stream of the selected loopback Host is exposed.
async fn subscribe(
    id: u32,
    data: &str,
    events: &Sender<(u32, String)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let connection: Value = serde_json::from_str(data)?;
    let origin =
        crate::web_compat::host_url(connection["origin"].as_str().ok_or("missing origin")?)
            .ok_or("invalid origin")?;
    let port = origin.port().ok_or("missing port")?;
    let mut request = format!("ws://127.0.0.1:{port}/api/remote.mux").into_client_request()?;
    request
        .headers_mut()
        .insert("origin", origin.origin().ascii_serialization().parse()?);
    request.headers_mut().insert(
        "cookie",
        connection["cookie"]
            .as_str()
            .ok_or("missing cookie")?
            .parse()?,
    );
    let (mut socket, _) = client_async(
        request,
        TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await?,
    )
    .await?;
    let open = json!({
        "type":"open", "streamId":"gpui-projections",
        "endpoint":"session/control", "payload":{"args":{}}
    });
    socket.send(Message::text(open.to_string())).await?;
    while let Some(item) = socket.next().await {
        match item? {
            Message::Text(text) => {
                events.send((id, text.to_string())).await?;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}
