use std::path::{Component, Path, PathBuf};

use gpui::{App, ClipboardItem, Div, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, Button, IconName};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn shell_label(name: &str) -> Option<&'static str> {
    match name {
        "pwsh" => Some("PowerShell"),
        "bash" => Some("Bash"),
        _ => None,
    }
}

#[derive(Deserialize)]
pub(super) struct ShellCommand {
    command: String,
    pub(super) description: Option<String>,
    workdir: Option<String>,
    #[serde(rename = "timeoutMs")]
    timeout: Option<f64>,
    #[serde(default)]
    run_in_background: bool,
}

impl ShellCommand {
    pub(super) fn parse(name: &str, arguments: &str) -> Option<Self> {
        shell_label(name)?;
        let command: Self = serde_json::from_str(arguments).ok()?;
        (!command.command.trim().is_empty()
            && command
                .description
                .as_deref()
                .is_none_or(|text| !text.trim().is_empty())
            && command
                .timeout
                .is_none_or(|timeout| timeout > 0.0 && timeout.is_finite()))
        .then_some(command)
    }

    pub(super) fn cwd(
        &self,
        result: Option<&TerminalResult>,
        workspace: Option<&Path>,
    ) -> Option<String> {
        if let Some(cwd) = result.and_then(|result| result.cwd.as_ref()) {
            return Some(cwd.clone());
        }
        let workdir = Path::new(self.workdir.as_deref().unwrap_or_default());
        let absolute = if self.description.is_some() && workdir.has_root() {
            workdir.to_path_buf()
        } else {
            result?;
            workspace?.join(workdir)
        };
        let mut normalized = PathBuf::new();
        for part in absolute.components() {
            match part {
                Component::CurDir => (),
                Component::ParentDir => {
                    normalized.pop();
                }
                part => normalized.push(part.as_os_str()),
            }
        }
        Some(normalized.display().to_string())
    }

    pub(super) fn render(
        &self,
        result: Option<&TerminalResult>,
        text: &str,
        workspace: Option<&Path>,
        cx: &App,
    ) -> Div {
        let colors = &cx.theme().colors;
        let command = self.command.clone();
        let cwd = self.cwd(result, workspace);
        let output = result.and_then(|result| result.output(text));
        let status = match result {
            None => Some(if self.run_in_background {
                "正在启动作业".into()
            } else {
                "运行中".into()
            }),
            Some(result) => result.status.badge(),
        };
        div()
            .ml_3()
            .flex()
            .flex_col()
            .min_w_0()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .bg(colors.muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .when_some(cwd, |row, cwd| {
                        row.child(div().flex_1().min_w_0().truncate().child(cwd))
                    })
                    .when_some(status, |row, status| {
                        row.child(div().flex_none().child(status))
                    })
                    .child(
                        Button::new("copy-shell-command")
                            .small()
                            .ghost()
                            .icon(IconName::Copy)
                            .tooltip("复制命令")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            }),
                    ),
            )
            .child(
                div()
                    .id("shell-command")
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .px_3()
                    .pb_2()
                    .font_family("Consolas")
                    .child(div().whitespace_nowrap().child(self.command.clone())),
            )
            .when_some(output, |row, output| {
                row.child(
                    div()
                        .id("shell-output")
                        .w_full()
                        .min_w_0()
                        .overflow_x_scroll()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(colors.border)
                        .font_family("Consolas")
                        .child(div().whitespace_nowrap().child(output.to_owned())),
                )
            })
    }
}

pub(super) struct TerminalResult {
    cwd: Option<String>,
    pub(super) status: TerminalStatus,
    output_len: Option<usize>,
}

pub(super) enum TerminalStatus {
    Exit(Option<i64>),
    Signal(String),
    Background,
    Promoted,
}

impl TerminalStatus {
    pub(super) fn failure_badge(&self) -> Option<String> {
        match self {
            Self::Exit(Some(0)) | Self::Background | Self::Promoted => None,
            Self::Exit(Some(code)) => Some(format!("退出码 {code}")),
            Self::Exit(None) => Some("无退出码".into()),
            Self::Signal(signal) => Some(format!("信号 {signal}")),
        }
    }

    fn badge(&self) -> Option<String> {
        match self {
            Self::Background => Some("后台作业".into()),
            Self::Promoted => Some("已转后台".into()),
            other => other.failure_badge(),
        }
    }
}

impl TerminalResult {
    pub(super) fn parse(command: &ShellCommand, message: &Value, meta: &Value) -> Option<Self> {
        // Persistent shells can complete a send while their process is still running.
        command.description.as_ref()?;
        let cwd = meta["cwd"]
            .as_str()
            .filter(|path| Path::new(path).has_root())
            .map(str::to_owned);
        if command.run_in_background {
            return Some(Self {
                cwd,
                status: TerminalStatus::Background,
                output_len: None,
            });
        }
        let [block] = message["content"].as_array()?.as_slice() else {
            return None;
        };
        let text = block["text"].as_str().filter(|_| block["type"] == "text")?;
        if has_spill_notice(text) {
            return None;
        }
        let marker = text.rsplit_once('\n');
        let last = marker.map_or(text, |(_, last)| last);
        let (status, output_len) = if last
            .strip_prefix("[still running after ")
            .and_then(|line| line.strip_suffix(']'))
            .and_then(|line| line.split_once("ms; moved to background job "))
            .is_some_and(|(wait, job)| wait.parse::<u64>().is_ok() && !job.is_empty())
        {
            (TerminalStatus::Promoted, text.len())
        } else if let Some((body, status)) =
            marker.and_then(|(body, last)| Some((body, exit_status(last)?)))
        {
            (status, body.strip_suffix('\r').unwrap_or(body).len())
        } else {
            (TerminalStatus::Exit(Some(0)), text.len())
        };
        Some(Self {
            cwd,
            status,
            output_len: Some(output_len),
        })
    }

    pub(super) fn output<'a>(&self, text: &'a str) -> Option<&'a str> {
        text.get(..self.output_len?)
    }
}

fn exit_status(line: &str) -> Option<TerminalStatus> {
    let line = line.strip_suffix(']')?;
    if let Some(signal) = line.strip_prefix("[killed by signal: ") {
        return (!signal.is_empty() && !signal.contains(']'))
            .then(|| TerminalStatus::Signal(signal.into()));
    }
    let code = line.strip_prefix("[exit code: ")?;
    let code = if code == "null" {
        None
    } else {
        let digits = code.strip_prefix('-').unwrap_or(code);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(code.parse().ok()?)
    };
    Some(TerminalStatus::Exit(code))
}

fn has_spill_notice(text: &str) -> bool {
    let Some(notice) = text.strip_suffix(')') else {
        return false;
    };
    let tail = notice.rsplit_once("\n\n").map_or(notice, |(_, last)| last);
    let Some((omitted, locator)) = tail
        .strip_prefix('(')
        .and_then(|tail| tail.split_once(" Full formatted result stored at: "))
    else {
        return false;
    };
    let omitted = omitted
        .split_once(" Omitted ")
        .map_or(omitted, |(bytes, _)| bytes);
    locator.contains(". ")
        && (omitted.is_empty()
            || omitted == "More bytes were omitted."
            || omitted
                .strip_prefix("Omitted ")
                .and_then(|count| count.strip_suffix(" bytes."))
                .is_some_and(|count| count.parse::<u64>().is_ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn terminal_preview_preserves_background_spill_and_legacy_results() {
        let result = |text| json!({"content":[{"type":"text","text":text}]});
        let args = r#"{"command":"dir","description":"List files","workdir":"a/../b"}"#;
        let command = ShellCommand::parse("pwsh", args).unwrap();
        let workspace = Path::new(r"C:\workspace");
        assert!(command.cwd(None, Some(workspace)).is_none());
        let old = TerminalResult::parse(&command, &result("目录"), &Value::Null).unwrap();
        assert_eq!(
            command.cwd(Some(&old), Some(workspace)).as_deref(),
            Some(r"C:\workspace\b")
        );
        assert!(command.cwd(Some(&old), None).is_none());
        for (text, badge, body) in [
            ("输出\n[killed by signal: SIGTERM]", "信号 SIGTERM", "输出"),
            ("\n[exit code: null]", "无退出码", ""),
            ("输出\r\n[exit code: -2]", "退出码 -2", "输出"),
        ] {
            let terminal = TerminalResult::parse(&command, &result(text), &Value::Null).unwrap();
            assert_eq!(terminal.status.failure_badge().as_deref(), Some(badge));
            assert_eq!(terminal.output(text), Some(body));
        }
        let spill = "部分输出\n\n(Omitted 2048 bytes. Full formatted result stored at: output.txt. Use read.)";
        assert!(TerminalResult::parse(&command, &result(spill), &Value::Null).is_none());
        let promoted = "partial\n[still running after 500ms; moved to background job fixture]";
        let terminal = TerminalResult::parse(&command, &result(promoted), &Value::Null).unwrap();
        assert!(matches!(terminal.status, TerminalStatus::Promoted));
        assert_eq!(terminal.output(promoted), Some(promoted));
        let background = ShellCommand::parse(
            "pwsh",
            r#"{"command":"dir","description":"List files","run_in_background":true}"#,
        )
        .unwrap();
        let terminal =
            TerminalResult::parse(&background, &result("started fixture"), &Value::Null).unwrap();
        assert!(matches!(terminal.status, TerminalStatus::Background));
        assert_eq!(terminal.output("started fixture"), None);
        let persistent = ShellCommand::parse("pwsh", r#"{"command":"dir"}"#).unwrap();
        assert!(TerminalResult::parse(&persistent, &result("partial"), &Value::Null).is_none());
    }
}
