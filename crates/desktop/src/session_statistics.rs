use dshr_agent_core::{SessionContextUsage, SessionStatsTotals, SessionTokenTotals};
use gpui::{
    Context, Div, ElementId, FontWeight, Hsla, PathBuilder, canvas, div, point, prelude::*, px,
    relative,
};
use rok_ui::prelude::{ActiveTheme, Button, Icon, IconName, Popover, Side};

use super::Conversation;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StatisticsPanel {
    Activity,
    Tokens,
    Context,
}

impl Conversation {
    pub(super) fn statistics_dock(&self, blank: bool, cx: &Context<Self>) -> Div {
        let mut readings = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap_2()
            .px_1()
            // DSH-ADAPT[composer-inset] 备用统计栏以 GPUI 边框盒容纳 22px 内容和 4px 顶部间距。
            .when(!blank, |row| row.pt(px(4.)).min_h(px(26.)));

        if let Some(statistics) = self.react_statistics(cx) {
            readings = readings.child(statistics);
        } else {
            readings = readings.child(self.native_statistics(cx));
        }

        let model = self.current_model();
        if let Some(context) = self
            .messages
            .stats
            .context_usage_for(&model.provider, &model.model)
        {
            let fraction = (context.used as f64 / context.capacity as f64).min(1.) as f32;
            let percent = format!("{}%", (fraction * 100.).round() as u32);
            let trigger = stat_button("session-context-usage")
                .tooltip(format!("上下文占用 {percent}"))
                .child(context_ring(fraction, cx.theme().colors.muted_foreground))
                .child(div().child(percent.clone()));
            readings = readings.child(self.stat_popover(
                StatisticsPanel::Context,
                "session-context-usage",
                trigger,
                context_details(context, fraction, percent, cx),
                cx,
            ));
        }
        readings
    }

    fn native_statistics(&self, cx: &Context<Self>) -> Div {
        let mut readings = div().flex().flex_wrap().items_center().gap_2();
        let stats = self.messages.stats.totals;
        let usage = self.messages.stats.tokens;
        let compact = self.ui_preferences.compact_performance_usage;
        let colors = cx.theme().colors.clone();
        let speed = output_speed(stats);
        let activity = if compact {
            speed
        } else if stats.steps > 0 {
            Some(reading(counts(stats), speed))
        } else {
            None
        };
        let hit = cache_hit(usage).map(|hit| format!("缓存命中 {hit}"));
        let total = token_total(usage);
        let usage_label = if compact {
            hit
        } else if total > 0 {
            Some(reading(format!("{} tok", abbreviated(total)), hit))
        } else {
            None
        };

        for (panel, id, icon, label, title, total, rows) in [
            (
                StatisticsPanel::Activity,
                "session-performance",
                IconName::Calendar,
                activity,
                "会话统计",
                counts(stats),
                activity_rows(stats),
            ),
            (
                StatisticsPanel::Tokens,
                "session-token-usage",
                IconName::FileText,
                usage_label,
                "Token 用量",
                exact_tokens(total),
                usage_rows(usage),
            ),
        ] {
            let Some(label) = label else { continue };
            if compact || rows.is_empty() {
                readings = readings.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Icon::new(icon).size(px(12.)).color(colors.muted_foreground))
                        .child(label),
                );
            } else {
                let trigger = stat_button(id).label(label).icon(icon);
                readings = readings.child(self.stat_popover(
                    panel,
                    id,
                    trigger,
                    stat_details(title, total, rows, cx),
                    cx,
                ));
            }
        }

        readings
    }

    fn stat_popover(
        &self,
        panel: StatisticsPanel,
        id: &'static str,
        trigger: Button,
        detail: Div,
        cx: &Context<Self>,
    ) -> Popover {
        let open = self
            .statistics_panel
            .as_ref()
            .is_some_and(|(scope, active)| *active == panel && self.is_turn_scope(scope));
        let scope = self.selected_scope();
        Popover::new((ElementId::from("statistics"), id))
            .side(Side::Top)
            .open(open)
            .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
                if *open {
                    this.statistics_panel = scope
                        .clone()
                        .filter(|scope| this.is_turn_scope(scope))
                        .map(|scope| (scope, panel));
                } else if this
                    .statistics_panel
                    .as_ref()
                    .is_some_and(|(_, active)| *active == panel)
                {
                    this.statistics_panel = None;
                }
                cx.notify();
            }))
            .w(px(286.))
            .p_3()
            .trigger(trigger)
            .child(detail)
    }
}

fn stat_button(id: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .h(px(22.))
        .gap_1()
        .px_1()
        .text_xs()
        .rounded_md()
}

fn stat_details(
    title: &'static str,
    total: String,
    rows: Vec<(&'static str, String)>,
    cx: &Context<Conversation>,
) -> Div {
    let muted = cx.theme().colors.muted_foreground;
    div()
        .flex()
        .flex_col()
        .gap_2()
        .text_sm()
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title)
                .child(total),
        )
        .children(rows.into_iter().map(|(label, value)| {
            div()
                .flex()
                .justify_between()
                .gap_2()
                .child(div().text_color(muted).child(label))
                .child(value)
        }))
}

fn context_details(
    context: SessionContextUsage,
    fraction: f32,
    percent: String,
    cx: &Context<Conversation>,
) -> Div {
    let colors = &cx.theme().colors;
    let total = context
        .system
        .saturating_add(context.tools)
        .saturating_add(context.messages);
    let parts = [
        ("系统提示词", context.system, colors.primary),
        ("工具定义", context.tools, colors.secondary_foreground),
        ("消息", context.messages, colors.muted_foreground),
    ];
    let bar = div()
        .w_full()
        .h(px(6.))
        .rounded_full()
        .overflow_hidden()
        .bg(colors.muted)
        .child(
            div()
                .flex()
                .w(relative(fraction))
                .h_full()
                .when(total == 0, |bar| bar.bg(colors.primary))
                .when(total > 0, |bar| {
                    bar.children(parts.iter().filter(|(_, tokens, _)| *tokens > 0).map(
                        |(_, tokens, color)| {
                            div()
                                .w(relative((*tokens as f64 / total as f64) as f32))
                                .h_full()
                                .bg(*color)
                        },
                    ))
                }),
        );
    let figures = format!(
        "约 {} / {} tok",
        abbreviated(context.used),
        abbreviated(context.capacity)
    );
    div()
        .flex()
        .flex_col()
        .gap_2()
        .text_sm()
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("上下文占用 {percent}")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(figures),
                ),
        )
        .child(bar)
        .children(parts.into_iter().filter(|(_, tokens, _)| *tokens > 0).map(
            |(label, tokens, color)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(6.)).rounded_full().bg(color))
                    .child(
                        div()
                            .flex_1()
                            .text_color(colors.muted_foreground)
                            .child(label),
                    )
                    .child(exact_tokens(tokens))
            },
        ))
}

fn context_ring(fraction: f32, ink: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let midpoint = bounds.center();
            for (sweep, color) in [(1., ink.opacity(0.28)), (fraction, ink)] {
                if sweep <= 0. {
                    continue;
                }
                let mut path = PathBuilder::stroke(px(1.4));
                for step in 0..=32 {
                    let angle = std::f32::consts::TAU * (sweep * step as f32 / 32. - 0.25);
                    let position = midpoint + point(px(5. * angle.cos()), px(5. * angle.sin()));
                    if step == 0 {
                        path.move_to(position);
                    } else {
                        path.line_to(position);
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .size(px(14.))
}

fn counts(stats: SessionStatsTotals) -> String {
    format!("{} 轮 {} 步", stats.turns, stats.steps)
}

fn reading(mut first: String, extra: Option<String>) -> String {
    if let Some(extra) = extra {
        first.push_str(" · ");
        first.push_str(&extra);
    }
    first
}

fn output_speed(stats: SessionStatsTotals) -> Option<String> {
    (stats.decode_ms > 0).then(|| {
        let speed = stats.decode_tokens as f64 * 1000.0 / stats.decode_ms as f64;
        let text = if speed >= 10.0 {
            speed.round().to_string()
        } else {
            number_to_tenths(speed)
        };
        format!("{text} tok/s")
    })
}

fn number_to_tenths(value: f64) -> String {
    ((value * 10.0).round() / 10.0).to_string()
}

fn duration(ms: f64) -> String {
    if ms < 60_000.0 {
        return format!("{}秒", number_to_tenths(ms / 1000.0));
    }
    let seconds = (ms / 1000.0).round() as u64;
    format!("{}分{}秒", seconds / 60, seconds % 60)
}

fn activity_rows(stats: SessionStatsTotals) -> Vec<(&'static str, String)> {
    [
        (stats.llm_ms > 0).then(|| ("模型用时", duration(stats.llm_ms as f64))),
        (stats.tool_ms > 0).then(|| ("工具调用用时", duration(stats.tool_ms as f64))),
        (stats.ttft_steps > 0).then(|| {
            (
                "首 token 平均（TTFT）",
                duration(stats.ttft_ms as f64 / stats.ttft_steps as f64),
            )
        }),
        output_speed(stats).map(|speed| ("输出速度（TPS）", speed)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn billed_input(usage: SessionTokenTotals) -> u64 {
    usage
        .uncached_input_tokens
        .saturating_add(usage.cache_read_tokens)
        .saturating_add(usage.cache_write_tokens)
}

fn token_total(usage: SessionTokenTotals) -> u64 {
    billed_input(usage).saturating_add(usage.output_tokens)
}

fn cache_hit(usage: SessionTokenTotals) -> Option<String> {
    let input = billed_input(usage);
    if input == 0 {
        return None;
    }
    let missed = u128::from(input - usage.cache_read_tokens);
    if missed == 0 {
        return Some("100%".into());
    }
    let denominator = u128::from(input);
    let rounded_loss = |scale| (2 * missed * scale + denominator - 1) / (2 * denominator);
    let whole_loss = rounded_loss(100);
    if whole_loss > 0 {
        return Some(format!("{}%", 100 - whole_loss));
    }
    let mut scale = 1_000;
    let mut nines = 0;
    while rounded_loss(scale) == 0 {
        scale *= 10;
        nines += 1;
    }
    Some(format!(
        "99.{}{}%",
        "9".repeat(nines),
        10 - rounded_loss(scale)
    ))
}

fn exact_tokens(count: u64) -> String {
    let digits = count.to_string();
    let mut label = String::new();
    for (index, digit) in digits.bytes().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            label.push(',');
        }
        label.push(char::from(digit));
    }
    label.push_str(" tok");
    label
}

fn abbreviated(count: u64) -> String {
    let scaled = |value: f64| {
        if value >= 100.0 {
            value.round().to_string()
        } else {
            number_to_tenths(value)
        }
    };
    match count {
        1_000_000.. => format!("{}M", scaled(count as f64 / 1_000_000.0)),
        1_000.. => format!("{}K", scaled(count as f64 / 1_000.0)),
        _ => count.to_string(),
    }
}

fn usage_rows(usage: SessionTokenTotals) -> Vec<(&'static str, String)> {
    [
        cache_hit(usage).map(|hit| ("缓存命中", hit)),
        Some(("未缓存输入", exact_tokens(usage.uncached_input_tokens))),
        Some(("缓存读取", exact_tokens(usage.cache_read_tokens))),
        (usage.cache_write_tokens > 0)
            .then(|| ("缓存写入", exact_tokens(usage.cache_write_tokens))),
        Some(("输出", exact_tokens(usage.output_tokens))),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        fs, io,
        path::{Path, PathBuf},
    };

    use dshr_agent_core::{
        Cancellation, InteractiveSessions, InteractiveTurn, Notification, SessionStats,
        SessionStatsEvent, TurnOutcome, run_interactive_turn,
    };

    use super::*;
    use crate::conversation::session_transcript::TranscriptRows;

    pub(crate) fn record_statistics_session(home: &Path) -> io::Result<(PathBuf, SessionStats)> {
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let script = home.join("model.json");
        fs::create_dir(&workspace)?;
        fs::write(&script, r#"[{"text":["一","二"],"delay_ms":4}]"#)?;
        let mut live = SessionStats::default();
        for prompt in ["第一次提问", "再次提问"] {
            let result = run_interactive_turn(
                InteractiveTurn {
                    data_dir: data_dir.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: "stats".into(),
                    prompt: prompt.into(),
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script.clone()),
                    allowed_tools: Default::default(),
                },
                &Cancellation::default(),
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice
                        && let Some(event) = SessionStatsEvent::capture(event)
                    {
                        live.apply(event);
                    }
                    Ok(())
                },
                None,
            )?;
            assert_eq!(result, TurnOutcome::Completed);
        }
        Ok((workspace, live))
    }

    #[test]
    fn live_statistics_match_reopened_native_history() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let (workspace, live) = record_statistics_session(fixture.path())?;
        let store = InteractiveSessions::open(&fixture.path().join("sessions"))?;
        let saved = store.history(&workspace, "stats")?;
        let restored = TranscriptRows::restore(&saved);
        assert_eq!(restored.stats.totals, live.totals);
        assert_eq!(restored.stats.tokens, live.tokens);
        assert_eq!(counts(restored.stats.totals), "2 轮 2 步");
        assert_eq!(restored.stats.totals.ttft_steps, 2);
        assert!(restored.stats.totals.llm_ms > 0);
        assert_eq!(token_total(restored.stats.tokens), 0);
        assert_eq!(
            cache_hit(SessionTokenTotals {
                cache_read_tokens: 20_000,
                uncached_input_tokens: 1,
                ..Default::default()
            })
            .as_deref(),
            Some("99.995%"),
        );
        Ok(())
    }
}
