use dshr_agent_core::{SessionTodo, TodoStatus};
use gpui::{Context, Div, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, Icon, IconName};

use super::Conversation;

#[derive(Default)]
pub(super) struct ComposerTodos {
    pub(super) rows: Vec<SessionTodo>,
    expanded: bool,
}

impl Conversation {
    pub(super) fn todo_dock(&self, cx: &mut Context<Self>) -> Option<Div> {
        let rows = &self.todos.rows;
        if rows.is_empty() {
            return None;
        }
        let colors = cx.theme().colors.clone();
        let expanded = self.todos.expanded;
        let counts = [
            TodoStatus::Completed,
            TodoStatus::InProgress,
            TodoStatus::Pending,
        ]
        .into_iter()
        .map(|status| {
            let count = rows.iter().filter(|row| row.status == status).count();
            (count, status_label(status))
        })
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" · ");
        let header = Button::new("toggle-todos")
            .small()
            .ghost()
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Check)
                            .size(px(14.))
                            .color(colors.muted_foreground),
                    )
                    .child("任务")
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(colors.muted_foreground)
                            .child(counts),
                    )
                    .child(
                        Icon::new(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronUp
                        })
                        .size(px(14.))
                        .color(colors.muted_foreground),
                    ),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.todos.expanded = !this.todos.expanded;
                cx.notify();
            }));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .rounded_lg()
                .border_1()
                .border_color(colors.input)
                .bg(colors.card)
                .px_2()
                .py_1()
                .child(header)
                .when(expanded, |dock| {
                    dock.child(
                        div()
                            .id("todo-list")
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .px_2()
                            .pb_1()
                            .children(rows.iter().map(|row| {
                                let glyph = match row.status {
                                    TodoStatus::Completed => IconName::CircleCheck,
                                    TodoStatus::InProgress => IconName::Dot,
                                    TodoStatus::Pending => IconName::Circle,
                                };
                                let color = if row.status == TodoStatus::InProgress {
                                    colors.primary
                                } else {
                                    colors.muted_foreground
                                };
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .text_sm()
                                    .child(Icon::new(glyph).size(px(14.)).color(color))
                                    .child(div().min_w_0().truncate().child(row.content.clone()))
                            })),
                    )
                }),
        )
    }
}

fn status_label(status: TodoStatus) -> &'static str {
    match status {
        TodoStatus::Completed => "已完成",
        TodoStatus::InProgress => "进行中",
        TodoStatus::Pending => "待处理",
    }
}
