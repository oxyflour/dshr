#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod child_turns;
#[cfg(windows)]
mod compat_question_drafts;
#[cfg(windows)]
mod compatibility_host;
#[cfg(windows)]
mod compatibility_journal;
#[cfg(windows)]
mod compatibility_turns;
#[cfg(windows)]
mod conversation;
#[cfg(windows)]
mod delegation_preferences;
#[cfg(windows)]
mod file_preview;
#[cfg(windows)]
mod mcp;
#[cfg(windows)]
mod model_preferences;
#[cfg(windows)]
mod permission_probe;
#[cfg(windows)]
mod ui_preferences;
#[cfg(windows)]
mod web_compat;
#[cfg(windows)]
mod workspace_state;

use gpui::{
    App, Application, Bounds, Context, Entity, SharedString, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use rok_ui::prelude::{ActiveTheme, AppRoot, Assets, Button, InputEvent, InputState, Textarea};

struct Desktop {
    composer: Entity<InputState>,
    committed: Option<SharedString>,
    _submit: Subscription,
}

impl Desktop {
    fn new(cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            InputState::new(cx)
                .with_multiline(true)
                .with_placeholder("输入文本以验证组字、候选和提交")
        });
        let submit = cx.subscribe(&composer, |this, _, event, cx| {
            if matches!(event, InputEvent::Submitted(_)) {
                this.submit(cx);
            }
        });
        Self {
            composer,
            committed: None,
            _submit: submit,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text().clone();
        if text.trim().is_empty() {
            return;
        }
        self.committed = Some(text);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &cx.theme().colors;
        AppRoot::new().child(
            div()
                .size_full()
                .bg(colors.background)
                .text_color(colors.foreground)
                .flex()
                .flex_col()
                .gap_3()
                .p_6()
                .child(div().text_lg().child("会话输入验证"))
                .child(
                    div()
                        .id("committed-text")
                        .flex_1()
                        .overflow_y_scroll()
                        .children(self.committed.iter().cloned()),
                )
                .child(Textarea::new(&self.composer))
                .child(
                    div().flex().justify_end().child(
                        Button::new("submit-composer")
                            .label("提交文本")
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    ),
                ),
        )
    }
}

fn main() {
    #[cfg(windows)]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--compat-permission-probe")
    {
        if let Err(error) = permission_probe::run() {
            eprintln!("dshr: {error}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(windows)]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--compat-window")
    {
        if let Err(error) = web_compat::run_probe() {
            eprintln!("dshr: {error}");
            std::process::exit(1);
        }
        return;
    }
    Application::new().with_assets(Assets).run(|app: &mut App| {
        rok_ui::init(app);
        #[cfg(windows)]
        conversation::bind_composer_keys(app);
        let window_size = size(px(1100.), px(760.));
        #[cfg(all(windows, feature = "render-probe"))]
        let window_size = if std::env::var_os("DSHR_RENDER_PROBE_CONFIG").is_some() {
            size(px(1600.), px(1000.))
        } else {
            window_size
        };
        let bounds = Bounds::centered(None, window_size, app);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("DSHR".into()),
                ..TitlebarOptions::default()
            }),
            ..WindowOptions::default()
        };
        #[cfg(windows)]
        if !std::env::args_os()
            .skip(1)
            .any(|arg| arg == "--input-probe")
        {
            app.open_window(options, |window, app| {
                conversation::Conversation::open(window, app)
            })
            .expect("open DSHR conversation window");
            app.activate(true);
            return;
        }
        app.open_window(options, |_, app| app.new(Desktop::new))
            .expect("open DSHR desktop window");
        app.activate(true);
    });
}
