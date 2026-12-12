use super::js_error;
use rquickjs::{CatchResultExt, Context, Ctx, Function, Runtime};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    io,
    rc::Rc,
    time::{Duration, Instant},
};
type Command = (u32, String, String);
const MAX_FRAME: usize = 512 * 1024;

// Guest contexts have no Rust callbacks or references to the parent globals.
// Requests are processed outside the parent Context::with guard on the same JS thread.
pub(super) struct Bridge {
    queue: Rc<RefCell<VecDeque<Command>>>,
    guests: HashMap<u32, Context>,
}

impl Bridge {
    pub(super) fn new() -> Self {
        Self {
            queue: Default::default(),
            guests: Default::default(),
        }
    }

    pub(super) fn install(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
        let queue = self.queue.clone();
        ctx.globals().set(
            "dshrGuest",
            Function::new(ctx.clone(), move |id: u32, kind: String, data: String| {
                queue.borrow_mut().push_back((id, kind, data));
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
