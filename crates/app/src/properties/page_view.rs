//! Drive and folder settings use the same cards, buttons, selection and focus as the rest of Arke.
use super::{
    Properties, PropertyPage, customize,
    page_content::{Action, Interaction, Row, Section},
};
use crate::{
    a11y::A11yExt as _,
    assets::Icon,
    components::{Button, Checkbox, Dropdown, DropdownOption},
    keynav::KeyStop as _,
    theme,
};
use gpui::{AnyElement, ClickEvent, Context, Role, div, prelude::*, px, svg};
use rust_i18n::t;

impl Properties {
    fn interact(&self, action: Interaction) {
        if let Some(host) = &self.sheet {
            host.act(self.page, action);
        }
    }

    pub(super) fn section(
        &self,
        ix: usize,
        section: &Section,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let icon = match self.page {
            PropertyPage::Tools if ix == 0 => Icon::Search,
            PropertyPage::Tools | PropertyPage::Hardware => Icon::Drive,
            PropertyPage::Sharing => Icon::Globe,
            PropertyPage::Security => Icon::KfUser,
            PropertyPage::Versions => Icon::Restore,
            PropertyPage::Customize => Icon::Folder,
            _ => Icon::Info,
        };
        let mut card = div()
            .flex()
            .flex_col()
            .p(theme::s_16())
            .gap(theme::s_8())
            .rounded(theme::r_8())
            .bg(theme::card())
            .border_1()
            .border_color(theme::line());
        if self.page == PropertyPage::Details {
            card = card.p_0().gap_0().overflow_hidden().child(
                div()
                    .flex()
                    .bg(theme::wash())
                    .font_weight(theme::FW_STRONG)
                    .border_b_1()
                    .border_color(theme::line())
                    .child(
                        div()
                            .w(gpui::relative(0.40))
                            .px(theme::s_8())
                            .py(theme::s_4())
                            .child(t!("props.property_label").into_owned()),
                    )
                    .child(
                        div()
                            .px(theme::s_8())
                            .py(theme::s_4())
                            .child(t!("props.property_value").into_owned()),
                    ),
            );

            for row in &section.rows {
                let line = match row {
                    Row::Field(label, value) => div()
                        .flex()
                        .items_stretch()
                        .child(
                            div()
                                .w(gpui::relative(0.40))
                                .flex_none()
                                .px(theme::s_8())
                                .py(theme::s_4())
                                .border_r_1()
                                .border_color(theme::line())
                                .text_color(theme::text_muted())
                                .child(label.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(theme::s_8())
                                .py(theme::s_4())
                                .child(value.clone()),
                        ),
                    Row::Text(group) => div()
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .font_weight(theme::FW_STRONG)
                        .child(group.clone()),
                    _ => div().p(theme::s_8()).child(self.property_row(row, cx)),
                };
                card = card.child(line.border_b_1().border_color(theme::line()));
            }
        } else if let [Row::Text(description), Row::Actions(actions)] = section.rows.as_slice() {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_16())
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_color(theme::text_muted())
                            .child(description.clone()),
                    )
                    .child(self.action_row(actions, cx)),
            );
        } else {
            for row in &section.rows {
                card = card.child(self.property_row(row, cx));
            }
        }
        div()
            .id(("props-section", ix))
            .flex()
            .flex_col()
            .gap(theme::s_6())
            .when(!section.title.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .text_color(theme::text_muted())
                        .font_weight(theme::FW_STRONG)
                        .child(
                            svg()
                                .path(icon.path())
                                .size(theme::s_16())
                                .text_color(theme::text_muted()),
                        )
                        .child(section.title.clone()),
                )
            })
            .child(card)
            .into_any_element()
    }

    fn action_row(&self, actions: &[Action], cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(theme::s_6())
            .children(actions.iter().map(|action| {
                let id = action.id;
                let button = Button::new(("props-action", id as usize), action.label.clone())
                    .selector(format!("props-action-{id}"))
                    .disabled(
                        if self.page == PropertyPage::Customize
                            && matches!(id, 14179 | 14182 | 14183)
                        {
                            self.saving_appearance
                        } else {
                            !action.enabled
                        },
                    )
                    .in_row()
                    .key_stop();
                let button = if matches!(id, 14416 | 1014 | 1003 | 1060) {
                    button.uac_shield()
                } else {
                    button
                };
                button.on_click(cx.listener(move |this, _, window, cx| {
                    if this.page == PropertyPage::Hardware && id == 1420 {
                        this.open_device(cx);
                    } else if this.page == PropertyPage::Customize && id == 14183 {
                        this.open_icons(window, cx);
                    } else if this.page == PropertyPage::Customize && id == 14182 {
                        this.browse_custom_file(false, window, cx);
                    } else if this.page == PropertyPage::Customize && id == 14179 {
                        this.save_custom(customize::Setting::Picture(None), cx);
                    } else {
                        this.interact(Interaction::Press(id));
                    }
                }))
            }))
            .into_any_element()
    }

    fn property_row(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        match row {
            Row::Text(text) => div()
                .text_color(theme::text_muted())
                .child(text.clone())
                .into_any_element(),
            Row::Field(label, value) => div()
                .flex()
                .gap(theme::s_16())
                .child(
                    div()
                        .w(px(150.))
                        .text_color(theme::text_muted())
                        .child(label.clone()),
                )
                .child(div().flex_1().min_w_0().child(value.clone()))
                .into_any_element(),
            Row::Actions(actions) => self.action_row(actions, cx),
            Row::Check(action, checked) => {
                let id = action.id;
                Checkbox::new(("props-check", id as usize), action.label.clone(), *checked)
                    .disabled(!action.enabled)
                    .key_stop()
                    .child(action.label.clone())
                    .on_toggle({
                        let view = cx.weak_entity();
                        move |_, _, cx| {
                            let _ =
                                view.update(cx, |this, _| this.interact(Interaction::Press(id)));
                        }
                    })
                    .into_any_element()
            }
            Row::Choices {
                id,
                labels,
                selected,
            } => {
                let id = *id;
                let label = selected
                    .and_then(|i| labels.get(i))
                    .cloned()
                    .unwrap_or_default();
                let open = self.template_cursor.is_some();
                let mut control = div().relative().w(theme::scaled_px(240.)).child(
                    div()
                        .id("props-template-combo")
                        .a11y_combo_named(t!("props.template"), label.clone(), open)
                        .key_stop()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(theme::s_12())
                        .h(theme::h_ctl_md())
                        .rounded(theme::r_4())
                        .bg(theme::paper())
                        .border_1()
                        .border_color(theme::line())
                        .child(label)
                        .child("▾")
                        .on_click(cx.listener({
                            let selected = *selected;
                            move |v, _, _, cx| {
                                v.template_cursor = if v.template_cursor.is_some() {
                                    None
                                } else {
                                    Some(selected.unwrap_or(0))
                                };
                                cx.notify();
                            }
                        }))
                        .on_key_down(cx.listener({
                            let choices = labels.clone();
                            let selected = *selected;
                            move |v, e: &gpui::KeyDownEvent, _, cx| {
                                let key = e.keystroke.key.as_str();
                                if let Some(i) = crate::components::dropdown::step(
                                    v.template_cursor.or(selected).unwrap_or(0),
                                    choices.len(),
                                    key,
                                ) {
                                    v.template_cursor = Some(i);
                                } else if matches!(key, "enter" | "space") {
                                    if let Some(i) = v.template_cursor.take() {
                                        if let Some(label) = choices.get(i) {
                                            v.interact(Interaction::Select {
                                                id,
                                                index: i,
                                                label: label.clone(),
                                            });
                                        }
                                    } else {
                                        v.template_cursor = Some(selected.unwrap_or(0));
                                    }
                                } else {
                                    return;
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }
                        })),
                );
                if open {
                    let bounds = std::rc::Rc::new(std::cell::Cell::new(None));
                    let trigger = bounds.clone();
                    control = control.child(
                        gpui::canvas(move |rect, _, _| trigger.set(Some(rect)), |_, (), _, _| {})
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    );
                    let panel = Dropdown::new("props-template-options", labels.len())
                        .label(t!("props.template"))
                        .absolute()
                        .top_full()
                        .left_0()
                        .w_full()
                        .bg(gpui::Rgba {
                            a: 1.,
                            ..theme::overlay()
                        })
                        .children(labels.iter().enumerate().map(|(index, name)| {
                            let label = name.clone();
                            DropdownOption::new(("props-template", index), name.clone())
                                .selected(*selected == Some(index))
                                .highlighted(self.template_cursor == Some(index))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.template_cursor = None;
                                    v.interact(Interaction::Select {
                                        id,
                                        index,
                                        label: label.clone(),
                                    });
                                    cx.notify();
                                }))
                        }))
                        .into_div()
                        .on_mouse_down_out(cx.listener(
                            move |v, event: &gpui::MouseDownEvent, _, cx| {
                                if !bounds
                                    .get()
                                    .is_some_and(|rect| rect.contains(&event.position))
                                {
                                    v.template_cursor = None;
                                    cx.notify();
                                }
                            },
                        ));
                    control = control.child(gpui::deferred(panel).with_priority(1));
                }
                control.into_any_element()
            }
            Row::Table {
                id,
                columns,
                rows,
                selected,
            } => {
                let id = *id;
                let cells = |values: &[String]| {
                    values
                        .iter()
                        .map(|s| div().min_w_0().flex_1().child(s.clone()))
                        .collect::<Vec<_>>()
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::s_2())
                    .when(columns.iter().any(|v| !v.is_empty()), |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(theme::s_8())
                                .px(theme::s_8())
                                .py(theme::s_4())
                                .text_color(theme::text_muted())
                                .text_size(theme::fs_12())
                                .children(cells(columns)),
                        )
                    })
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div().text_color(theme::text_muted()).child(
                                t!(if self.page == PropertyPage::Versions {
                                    "props.no_versions"
                                } else {
                                    "props.no_entries"
                                })
                                .into_owned(),
                            ),
                        )
                    })
                    .children(rows.iter().enumerate().map(|(index, row)| {
                        let label = row.first().cloned().unwrap_or_default();
                        let on = *selected == Some(index);
                        div()
                            .id((format!("props-list-{id}").into(), index)
                                as (gpui::SharedString, usize))
                            .a11y(Role::ListBoxOption, row.join(" · "))
                            .aria_selected(on)
                            .key_stop()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .rounded(theme::r_4())
                            .cursor_pointer()
                            .px(theme::s_8())
                            .py(theme::s_6())
                            .when(on, |d| d.bg(theme::selection()))
                            .when(!on, |d| d.hover(|h| h.bg(theme::wash())))
                            .children(cells(row))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.interact(Interaction::Select {
                                    id,
                                    index,
                                    label: label.clone(),
                                })
                            }))
                    }))
                    .into_any_element()
            }
            Row::Rights {
                allow,
                deny,
                entries,
            } => {
                let column = |s: String| {
                    div()
                        .w(px(73.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(s)
                };
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .text_color(theme::text_muted())
                            .text_size(theme::fs_12())
                            .child(div().flex_1())
                            .child(column(allow.clone()))
                            .child(column(deny.clone())),
                    )
                    .children(entries.iter().map(|(name, a, d)| {
                        div()
                            .flex()
                            .items_center()
                            .py(theme::s_6())
                            .border_t_1()
                            .border_color(theme::line())
                            .child(div().flex_1().child(name.clone()))
                            .child(column(if *a { "✓" } else { "—" }.into()))
                            .child(column(if *d { "✓" } else { "—" }.into()))
                    }))
                    .into_any_element()
            }
        }
    }
}
