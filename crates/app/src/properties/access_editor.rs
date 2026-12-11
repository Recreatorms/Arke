//! The NTFS and SMB editors share controls, but each edits its own security descriptor.
use super::{Properties, PropertyPage};
use crate::{a11y::A11yExt as _, assets::Icon, keynav::KeyStop as _};
use crate::{
    components::{Button, ButtonVariant, Checkbox, field},
    platform::windows::access::{self, Access, Change, Edit, Target},
    text_input::TextInput,
    theme,
};
use gpui::{AnyElement, Context, Div, Entity, Window, div, prelude::*};
use rust_i18n::t;

#[derive(Clone, Copy, PartialEq)]
enum Form {
    List,
    Rule(Option<usize>),
    Permissions(usize),
    Remove(usize),
    Owner,
    Inheritance,
    Publish,
    PublishAdvanced,
    ShareRules,
    Cache,
    Comment,
    Limit,
    Unpublish,
}

#[derive(Clone, Copy, PartialEq)]
enum SharePanel {
    Permissions,
    Caching,
}
struct DraftGrant {
    account: Entity<TextInput>,
    mask: u32,
    deny: bool,
}

fn input(text: &str, cx: &mut Context<Properties>) -> Entity<TextInput> {
    cx.new(|cx| {
        let mut field = TextInput::new("", cx).key_stop();
        field.set_text(text.to_owned(), cx);
        field
    })
}

pub(super) struct Editor {
    panel: Option<SharePanel>,
    cache: u32,
    grants: Vec<DraftGrant>,
    selected: usize,
    advanced: bool,
    masks: access::PermissionMasks,
    share_settings: bool,
    loaded: bool,
    names: Vec<String>,
    share: Option<String>,
    data: Option<Access>,
    form: Form,
    account: Entity<TextInput>,
    name: Entity<TextInput>,
    comment: Entity<TextInput>,
    limit: Entity<TextInput>,
    mask: u32,
    deny: bool,
    flags: u8,
    pub(super) saving: bool,
    error: Option<String>,
}
fn stack() -> Div {
    div().flex().flex_col().gap(theme::s_8())
}
fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(theme::s_8())
}
fn card() -> Div {
    stack()
        .p(theme::s_16())
        .bg(theme::card())
        .rounded(theme::r_8())
        .border_1()
        .border_color(theme::line())
}
fn caption(key: &str) -> String {
    t!(key).into_owned()
}
use access::specific;
fn level(mask: u32) -> String {
    let mask = specific(mask);
    match mask {
        access::FULL => caption("props.full"),
        access::CHANGE => caption("props.modify"),
        access::READ => caption("props.execute"),
        0x120089 => caption("props.read"),
        _ => {
            let bits: Vec<_> = RIGHTS
                .iter()
                .filter(|(bit, _)| mask & bit != 0)
                .map(|(_, key)| caption(key))
                .collect();
            if bits.len() == 1 {
                bits[0].clone()
            } else {
                caption("props.special")
            }
        }
    }
}
#[cfg(test)]
impl Properties {
    pub(crate) fn share_state_for_test(&self) -> Option<Option<String>> {
        let e = self.access_editor.as_ref()?;
        assert!(e.error.is_none(), "SMB editor: {:?}", e.error);
        (e.loaded && !e.saving && e.form == Form::List).then(|| e.share.clone())
    }
    pub(crate) fn fill_test_share(&mut self, name: &str, account: &str, cx: &mut Context<Self>) {
        let e = self.access_editor.as_mut().unwrap();
        assert!(matches!(e.form, Form::PublishAdvanced));
        e.name.update(cx, |field, cx| field.set_text(name, cx));
        e.comment
            .update(cx, |field, cx| field.set_text("Arke test", cx));
        e.limit.update(cx, |field, cx| field.set_text("2", cx));
        e.grants[0]
            .account
            .update(cx, |field, cx| field.set_text(account, cx));
    }
}
#[cfg(test)]
impl Editor {
    pub(super) fn ready_for_test(&self) -> bool {
        self.loaded && self.error.is_none()
    }
}
fn toggle_permission(
    masks: &mut access::PermissionMasks,
    deny: bool,
    on: bool,
    bit: u32,
    advanced: bool,
) {
    let before = specific(masks.get(deny));
    if on {
        masks.set(deny, before | bit);
        // Only remove the rights actually denied. Standard read-control/synchronization
        // bits shared by presets must not clear unrelated grants when selecting Write.
        let other = specific(masks.get(!deny));
        if other & bit != 0 {
            masks.set(!deny, other & !bit);
        }
    } else {
        let remove = if advanced || bit == access::FULL || before == bit {
            bit
        } else {
            bit & !0x120000
        };
        masks.set(deny, before & !remove);
    }
}

const BASIC_RIGHTS: &[(u32, &str)] = &[
    (access::FULL, "props.full"),
    (access::CHANGE, "props.modify"),
    (access::READ, "props.execute"),
    (1, "props.list"),
    (0x120089, "props.read"),
    (0x120116, "props.write"),
];
const RIGHTS: &[(u32, &str)] = &[
    (1, "rights.data"),
    (2, "rights.write_data"),
    (4, "rights.append"),
    (8, "rights.read_ea"),
    (16, "rights.write_ea"),
    (32, "rights.execute"),
    (64, "rights.delete_child"),
    (128, "rights.read_attrs"),
    (256, "rights.write_attrs"),
    (0x10000, "sel.delete"),
    (0x20000, "rights.read_acl"),
    (0x40000, "rights.write_acl"),
    (0x80000, "rights.owner"),
    (0x100000, "rights.sync"),
];

impl Properties {
    pub(super) fn load_access(&mut self, requested: Option<String>, cx: &mut Context<Self>) {
        let page = self.page;
        let path = self.targets[0].0.clone();
        let initial = access::default_share_name(&path);
        self.access_epoch = self.access_epoch.wrapping_add(1);
        let epoch = self.access_epoch;
        let preserve = self
            .access_editor
            .as_ref()
            .is_some_and(|e| e.saving && matches!(e.form, Form::Permissions(_)));
        let selected = self
            .access_editor
            .as_ref()
            .filter(|_| preserve)
            .and_then(|e| {
                let data = e.data.as_ref()?;
                let r = data.rules.get(e.selected)?;
                let was = data.masks(e.selected);
                let kind = if e.masks.deny != was.deny && e.masks.deny != 0 {
                    1
                } else if e.masks.allow != 0 {
                    0
                } else {
                    r.kind
                };
                let mask = specific(e.masks.get(kind == 1));
                let mask = if r.flags & 16 != 0
                    && !data.requires_conversion(e.selected, e.masks, e.flags)
                {
                    mask & !specific(was.get(kind == 1))
                } else {
                    mask
                };
                Some((r.sid.clone(), kind, e.flags, mask))
            });
        if !preserve {
            self.access_editor = Some(Editor {
                panel: None,
                cache: 0,
                grants: Vec::new(),
                selected: 0,
                advanced: false,
                masks: Default::default(),
                share_settings: false,
                loaded: false,
                names: vec![],
                share: None,
                data: None,
                form: Form::List,
                account: input("", cx),
                name: input(&initial, cx),
                comment: input("", cx),
                limit: input("20", cx),
                mask: access::READ,
                deny: false,
                flags: 0,
                saving: false,
                error: None,
            });
        }
        let (tx, rx) = flume::bounded(1);
        crate::explorer::spawn_thread("properties-read-access", move || {
            let read = || {
                if page == PropertyPage::Security {
                    return (vec![], None, access::read(&Target::File(path)).map(Some));
                }
                let names = match access::share_names(&path) {
                    Ok(names) => names,
                    Err(e) => return (vec![], None, Err(e)),
                };
                let share = requested
                    .filter(|n| names.contains(n))
                    .or_else(|| names.first().cloned());
                let result = share
                    .as_ref()
                    .map(|name| {
                        access::read(&Target::Share {
                            folder: path,
                            name: name.clone(),
                        })
                    })
                    .transpose();
                (names, share, result)
            };
            let _ = tx.send(read());
        });
        cx.spawn(async move |this, cx| {
            let Ok((names, share, result)) = rx.recv_async().await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                if v.access_epoch != epoch || v.page != page {
                    return;
                }
                if let Some(e) = &mut v.access_editor {
                    e.loaded = true;
                    e.saving = false;
                    e.form = Form::List;
                    e.names = names;
                    e.share = share;
                    match result {
                        Ok(data) => {
                            if let Some((sid, kind, flags, mask)) = &selected
                                && let Some(data) = &data
                            {
                                e.selected = data
                                    .rules
                                    .iter()
                                    .position(|r| {
                                        &r.sid == sid
                                            && r.kind == *kind
                                            && r.flags == *flags
                                            && specific(r.mask) == *mask
                                    })
                                    .or_else(|| data.rules.iter().position(|r| &r.sid == sid))
                                    .unwrap_or(0);
                            }
                            e.data = data;
                        }
                        Err(err) => {
                            e.data = None;
                            e.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn permissions_footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.page != PropertyPage::Security {
            return None;
        }
        let e = self.access_editor.as_ref()?;
        let Form::Permissions(i) = e.form else {
            return None;
        };
        let data = e.data.as_ref()?;
        let dirty =
            data.masks(i).resolved() != e.masks.resolved() || e.flags != data.rules[i].flags & 15;
        let inherited = data.requires_conversion(i, e.masks, e.flags);
        let apply = Button::new(
            "permissions-apply",
            caption(if inherited {
                "rights.convert_apply"
            } else {
                "props.apply"
            }),
        )
        .in_row()
        .key_stop()
        .variant(ButtonVariant::Primary)
        .disabled(!dirty || e.saving)
        .on_click(cx.listener(|v, _, window, cx| v.save_access(window, cx)));
        let cancel = Button::new("permissions-cancel", caption("props.cancel"))
            .in_row()
            .key_stop()
            .disabled(e.saving)
            .on_click(cx.listener(|v, _, window, cx| v.access_form(Form::List, window, cx)));
        Some(
            row()
                .justify_end()
                .child(apply)
                .child(cancel)
                .into_any_element(),
        )
    }

    pub(super) fn cancel_access_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(self.page, PropertyPage::Security | PropertyPage::Sharing) {
            return false;
        }
        if self
            .access_editor
            .as_ref()
            .is_some_and(|e| e.form != Form::List)
        {
            self.access_form(Form::List, window, cx);
            return true;
        }
        false
    }
    fn access_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = &mut self.access_editor else {
            return;
        };
        if e.saving {
            return;
        }
        window.focus(&self.focus, cx);
        e.form = form;
        e.panel = None;
        if matches!(form, Form::Publish | Form::PublishAdvanced) {
            let initial = access::default_share_name(&self.targets[0].0);
            e.name.update(cx, |f, cx| f.set_text(initial, cx));
            e.limit.update(cx, |f, cx| f.set_text("20", cx));
            e.comment.update(cx, |f, cx| f.set_text(String::new(), cx));
            e.cache = 0;
            e.grants = vec![DraftGrant {
                account: input(&access::default_share_account(), cx),
                mask: access::READ,
                deny: false,
            }];
        }
        if form == Form::Cache
            && let Some((_, _, mode)) = e.data.as_ref().and_then(|d| d.share.as_ref())
        {
            e.cache = *mode;
        }

        e.advanced = false;
        e.error = None;
        e.mask = access::READ;
        e.deny = false;
        e.flags = if self.page == PropertyPage::Security && self.targets[0].1 {
            3
        } else {
            0
        };
        if let Form::Permissions(i) = form
            && let Some(data) = &e.data
        {
            e.selected = i;
            e.masks = data.masks(i);
            e.flags = data.rules[i].flags & 15;
        }
        let mut name = String::new();
        if let Form::Rule(Some(i)) = form
            && let Some(r) = e.data.as_ref().and_then(|d| d.rules.get(i))
        {
            name = if r.name.is_empty() {
                r.sid.clone()
            } else {
                r.name.clone()
            };
            e.deny = r.kind == 1;
            e.mask = r.mask;
            e.flags = r.flags & 15;
        } else if form == Form::Owner {
            name = e
                .data
                .as_ref()
                .map_or_else(String::new, |d| d.owner.clone());
        }
        if matches!(form, Form::Comment | Form::Limit)
            && let Some((comment, limit, _)) = e.data.as_ref().and_then(|d| d.share.as_ref())
        {
            name = if form == Form::Comment {
                comment.clone()
            } else if *limit == u32::MAX {
                String::new()
            } else {
                limit.to_string()
            };
        }
        e.account.update(cx, |f, cx| f.set_text(name, cx));
        cx.notify();
    }
    fn share_options(
        &self,
        mut form: Div,
        e: &Editor,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        use windows::Win32::Storage::FileSystem::{
            CSC_CACHE_AUTO_REINT, CSC_CACHE_MANUAL_REINT, CSC_CACHE_NONE, CSC_CACHE_VDO,
        };
        if e.form != Form::Cache {
            let mut tabs = row();
            for (id, label, panel) in [
                (
                    "draft-permissions",
                    "props.permissions",
                    SharePanel::Permissions,
                ),
                ("draft-cache", "share.cache", SharePanel::Caching),
            ] {
                tabs = tabs.child(
                    Button::new(id, caption(label))
                        .in_row()
                        .key_stop()
                        .variant(if e.panel == Some(panel) {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Standard
                        })
                        .disabled(e.saving)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(e) = &mut v.access_editor {
                                e.panel = (e.panel != Some(panel)).then_some(panel);
                            }
                            cx.notify();
                        })),
                );
            }
            form = form.child(tabs);
        }
        if e.form == Form::Cache || e.panel == Some(SharePanel::Caching) {
            let mut body = stack().child(
                div()
                    .font_weight(theme::FW_STRONG)
                    .child(caption("share.cache")),
            );
            for (i, (value, label)) in [
                (CSC_CACHE_MANUAL_REINT, "share.offline_manual"),
                (CSC_CACHE_NONE, "share.offline_none"),
                (CSC_CACHE_AUTO_REINT, "share.offline_auto"),
                (CSC_CACHE_VDO, "share.offline_programs"),
            ]
            .into_iter()
            .enumerate()
            {
                body = body.child(
                    Button::new(("cache-mode", i), caption(label))
                        .in_row()
                        .key_stop()
                        .variant(if e.cache == value {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Standard
                        })
                        .disabled(e.saving)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(e) = &mut v.access_editor {
                                e.cache = value;
                            }
                            cx.notify();
                        })),
                );
            }
            return form.child(body);
        }
        if e.panel != Some(SharePanel::Permissions) {
            if let Some(g) = e.grants.first() {
                form = form.child(div().text_color(theme::text_muted()).child(format!(
                    "{} · {} · {}",
                    g.account.read(cx).text(),
                    caption(if g.deny { "props.deny" } else { "props.allow" }),
                    if g.mask == access::READ {
                        caption("props.read")
                    } else {
                        level(g.mask)
                    }
                )));
            }
            return form;
        }
        for (i, g) in e.grants.iter().enumerate() {
            let mut choices = row();
            for (n, (mask, key)) in [
                (access::READ, "props.read"),
                (access::CHANGE, "props.modify"),
                (access::FULL, "props.full"),
            ]
            .into_iter()
            .enumerate()
            {
                choices = choices.child(
                    Button::new(("share-mask", i * 3 + n), caption(key))
                        .in_row()
                        .key_stop()
                        .variant(if g.mask == mask {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Standard
                        })
                        .disabled(e.saving)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(g) =
                                v.access_editor.as_mut().and_then(|e| e.grants.get_mut(i))
                            {
                                g.mask = mask;
                            }
                            cx.notify();
                        })),
                );
            }
            for (n, (deny, key)) in [(false, "props.allow"), (true, "props.deny")]
                .into_iter()
                .enumerate()
            {
                choices = choices.child(
                    Button::new(("share-type", i * 2 + n), caption(key))
                        .in_row()
                        .key_stop()
                        .variant(if g.deny == deny {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Standard
                        })
                        .disabled(e.saving)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(g) =
                                v.access_editor.as_mut().and_then(|e| e.grants.get_mut(i))
                            {
                                g.deny = deny;
                            }
                            cx.notify();
                        })),
                );
            }
            form = form.child(
                stack()
                    .child(caption("rights.account"))
                    .child(field(&g.account, window, cx))
                    .child(
                        choices.child(
                            Button::new(("share-remove", i), caption("openwith.remove"))
                                .in_row()
                                .key_stop()
                                .disabled(e.saving || e.grants.len() == 1)
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if let Some(e) = &mut v.access_editor {
                                        e.grants.remove(i);
                                    }
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }
        form.child(
            row().child(
                Button::new("share-add-rule", caption("rights.add_rule"))
                    .in_row()
                    .key_stop()
                    .disabled(e.saving)
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(e) = &mut v.access_editor {
                            e.grants.push(DraftGrant {
                                account: input("", cx),
                                mask: access::READ,
                                deny: false,
                            });
                        }
                        cx.notify();
                    })),
            ),
        )
    }
    fn save_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = &mut self.access_editor else {
            return;
        };
        if e.saving {
            return;
        }
        window.focus(&self.focus, cx);
        let account = e.account.read(cx).text().trim().to_owned();
        let path = self.targets[0].0.clone();
        let page = self.page;
        let mut share = e.share.clone();
        let edit = match e.form {
            Form::List | Form::ShareRules => return,
            Form::Cache => Edit::ShareCache {
                before: e.data.as_ref().unwrap().share.as_ref().unwrap().2,
                after: e.cache,
            },
            Form::Permissions(index) => {
                let Some(data) = &e.data else { return };
                let rule = &data.rules[index];
                if e.masks.resolved() == data.masks(index).resolved() && e.flags == rule.flags & 15
                {
                    e.form = Form::List;
                    cx.notify();
                    return;
                }
                Edit::Permissions {
                    index,
                    masks: e.masks,
                    scope: e.flags,
                    convert_inherited: data.requires_conversion(index, e.masks, e.flags),
                }
            }
            Form::Rule(index) => Edit::Rule {
                index,
                account,
                deny: e.deny,
                mask: e.mask,
                flags: e.flags,
            },
            Form::Remove(i) if page == PropertyPage::Security => Edit::Permissions {
                index: i,
                masks: Default::default(),
                scope: e.data.as_ref().unwrap().rules[i].flags & 15,
                convert_inherited: false,
            },
            Form::Remove(i) => Edit::Remove(i),
            Form::Owner => Edit::Owner(account),
            Form::Inheritance => Edit::Inherit(e.data.as_ref().unwrap().protected),
            Form::Publish | Form::PublishAdvanced => {
                share = Some(e.name.read(cx).text().trim().to_owned());
                let mut limit = u32::MAX;
                let mut comment = String::new();
                if e.form == Form::PublishAdvanced {
                    comment = e.comment.read(cx).text().to_owned();
                    let value = e.limit.read(cx).text().trim();
                    if !value.is_empty() {
                        let Some(n) = value.parse::<u32>().ok().filter(|n| *n > 0) else {
                            e.error = Some(caption("rights.invalid_limit"));
                            cx.notify();
                            return;
                        };
                        limit = n;
                    }
                }
                Edit::Publish {
                    limit,
                    comment,
                    grants: e
                        .grants
                        .iter()
                        .map(|g| access::ShareGrant {
                            account: g.account.read(cx).text().trim().to_owned(),
                            mask: g.mask,
                            deny: g.deny,
                        })
                        .collect(),
                    cache: e.cache,
                }
            }
            Form::Comment => Edit::ShareComment {
                before: e.data.as_ref().unwrap().share.as_ref().unwrap().0.clone(),
                after: account,
            },
            Form::Limit => {
                let after = if account.is_empty() {
                    u32::MAX
                } else if let Ok(n) = account.parse::<u32>()
                    && n > 0
                {
                    n
                } else {
                    e.error = Some(caption("rights.invalid_limit"));
                    cx.notify();
                    return;
                };
                Edit::ShareLimit {
                    before: e.data.as_ref().unwrap().share.as_ref().unwrap().1,
                    after,
                }
            }
            Form::Unpublish => Edit::Unpublish,
        };
        let target = if page == PropertyPage::Security {
            Target::File(path)
        } else {
            let Some(name) = share.clone() else { return };
            Target::Share { folder: path, name }
        };
        let change = Change {
            target,
            version: e
                .data
                .as_ref()
                .map_or_else(String::new, |d| d.version.clone()),
            edit,
        };
        e.saving = true;
        e.error = None;
        let epoch = self.access_epoch;
        cx.notify();
        let (tx, rx) = flume::bounded(1);
        crate::explorer::spawn_thread("properties-save-access", move || {
            let _ = tx.send(access::save(&change));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv_async().await else { return; };
            let _ = this.update(cx, |v, cx| {
                if v.access_epoch != epoch {
                    return;
                }
                if let Err(message) = result {
                    if let Some(e) = &mut v.access_editor {
                        e.error = Some(message);
                        e.saving = false;
                    }
                } else {
                    v.load_access(share, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn access_page(&self, w: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(e) = &self.access_editor else {
            return div()
                .child(t!("info.loading").into_owned())
                .into_any_element();
        };
        let sharing = self.page == PropertyPage::Sharing;
        let mut body = stack()
            .id("props-access-editor")
            .a11y(gpui::Role::TabPanel, caption(self.page.key()))
            .debug_selector(|| "props-access-editor".into());
        if let Some(err) = &e.error {
            body = body.child(crate::components::error_line(err.clone()));
        }
        let open = |id: &'static str, key: &str, form, cx: &mut Context<Self>| {
            Button::new(id, caption(key))
                .in_row()
                .key_stop()
                .disabled(e.saving || matches!(e.form, Form::Permissions(_)))
                .on_click(cx.listener(move |v, _, window, cx| v.access_form(form, window, cx)))
        };
        if sharing && e.form == Form::List && e.loaded {
            let path = &self.targets[0].0;
            let share_path = e.share.as_ref().map(|name| {
                format!(
                    r"\\{}\{}",
                    std::env::var("COMPUTERNAME").unwrap_or_default(),
                    name
                )
            });
            let advanced = if e.share.is_some() {
                Button::new("share-settings", caption("props.advanced_share"))
                    .in_row()
                    .key_stop()
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(e) = &mut v.access_editor {
                            e.share_settings = !e.share_settings;
                        }
                        cx.notify();
                    }))
            } else {
                open(
                    "share-advanced",
                    "props.advanced_share",
                    Form::PublishAdvanced,
                    cx,
                )
            };
            let mut network = row();
            if let Some(p) = share_path {
                network = network
                    .child(
                        div()
                            .text_color(theme::text_muted())
                            .child(caption("rights.network_path")),
                    )
                    .child(p.clone())
                    .child(
                        Button::new("copy-network-path", caption("menu.copy_path"))
                            .in_row()
                            .key_stop()
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.clone()))
                            }),
                    );
            } else if e.error.is_none() {
                network = network.child(caption("rights.not_shared"));
            }
            let summary = card()
                .child(
                    div()
                        .font_weight(theme::FW_STRONG)
                        .child(path.display().to_string()),
                )
                .child(network)
                .child(
                    row()
                        .child(
                            open("share-add", "rights.publish", Form::Publish, cx)
                                .disabled(self.is_drive() || e.saving || e.error.is_some()),
                        )
                        .child(advanced.disabled(e.saving || e.error.is_some())),
                );
            let settings = Button::new("network-settings", caption("rights.sharing_settings"))
                .key_stop()
                .in_row()
                .on_click(|_, _, cx| {
                    crate::workspace::update_page::open_url(
                        "ms-settings:network-advancedsharing",
                        cx,
                    )
                });
            body = body.child(summary).child(
                card()
                    .child(
                        div()
                            .font_weight(theme::FW_STRONG)
                            .child(caption("props.password")),
                    )
                    .child(caption("rights.password_help"))
                    .child(row().child(settings)),
            );

            let mut list = row();
            for (i, name) in e.names.iter().enumerate() {
                let n = name.clone();
                list = list.child(
                    Button::new(
                        ("share", i),
                        format!(
                            r"\\{}\{}",
                            std::env::var("COMPUTERNAME").unwrap_or_default(),
                            name
                        ),
                    )
                    .in_row()
                    .key_stop()
                    .disabled(e.share.as_ref() == Some(name))
                    .on_click(cx.listener(move |v, _, _, cx| v.load_access(Some(n.clone()), cx))),
                );
            }
            body = body.child(list);
        }
        if matches!(e.form, Form::List | Form::ShareRules | Form::Permissions(_)) {
            let Some(data) = &e.data else {
                if e.loaded && sharing && e.error.is_none() {
                    return body.into_any_element();
                }
                return body
                    .child(if e.error.is_none() {
                        div()
                            .child(t!("info.loading").into_owned())
                            .into_any_element()
                    } else {
                        Button::new("access-retry", caption("rights.retry"))
                            .key_stop()
                            .on_click(cx.listener(|v, _, _, cx| v.load_access(None, cx)))
                            .into_any_element()
                    })
                    .into_any_element();
            };
            let mut header = row();
            if sharing && e.form == Form::ShareRules {
                return body
                    .child(row().child(open("share-back", "nav.back", Form::List, cx)))
                    .child(self.permission_browser(data, e, true, w, cx))
                    .into_any_element();
            }
            if sharing {
                header = header.child(open("share-stop", "rights.stop", Form::Unpublish, cx));
            } else {
                header = header
                    .child(
                        div()
                            .text_color(theme::text_muted())
                            .child(caption("rights.owner_label")),
                    )
                    .child(
                        div()
                            .font_weight(theme::FW_STRONG)
                            .child(short_name(&data.owner).to_owned())
                            .id("owner-name")
                            .tooltip(crate::workspace::tooltip(data.owner.clone())),
                    )
                    .child(open("edit-owner", "props.change", Form::Owner, cx))
                    .child(open(
                        "edit-inheritance",
                        if data.protected {
                            "rights.enable_inherit"
                        } else {
                            "rights.disable_inherit"
                        },
                        Form::Inheritance,
                        cx,
                    ));
            }
            if !sharing && !matches!(e.form, Form::Permissions(_)) {
                header = header.child(
                    Button::new("audit-effective", caption("rights.audit_effective"))
                        .in_row()
                        .key_stop()
                        .on_click(cx.listener(|v, _, window, _| {
                            v.prepare_sheet(window);
                            if let Some(host) = &v.sheet {
                                v.opened_advanced_security = true;
                                host.select(Some(PropertyPage::Security));
                                host.act(
                                    PropertyPage::Security,
                                    super::page_content::Interaction::Press(1005),
                                );
                            }
                        })),
                );
            }
            body = body.child(header);
            if let Some((comment, limit, _)) = &data.share
                && e.share_settings
            {
                body = body.child(
                    card()
                        .child(
                            row()
                                .child(open(
                                    "share-permissions",
                                    "props.permissions",
                                    Form::ShareRules,
                                    cx,
                                ))
                                .child(open("share-caching", "share.cache", Form::Cache, cx)),
                        )
                        .child(
                            row()
                                .justify_between()
                                .child(format!("{} · {}", caption("rights.comment"), comment))
                                .child(open("share-comment", "rights.edit", Form::Comment, cx)),
                        )
                        .child(
                            row()
                                .justify_between()
                                .child(format!(
                                    "{} · {}",
                                    caption("rights.limit"),
                                    if *limit == u32::MAX {
                                        caption("rights.unlimited")
                                    } else {
                                        limit.to_string()
                                    }
                                ))
                                .child(open("share-limit", "rights.edit", Form::Limit, cx)),
                        ),
                );
            }
            if sharing {
                return body.into_any_element();
            }
            return body
                .child(self.permission_browser(data, e, sharing, w, cx))
                .into_any_element();
        }
        let mut form = card();
        if matches!(e.form, Form::Publish | Form::PublishAdvanced) {
            form = form
                .child(div().font_weight(theme::FW_STRONG).child(caption(
                    if e.form == Form::PublishAdvanced {
                        "props.advanced_share"
                    } else {
                        "rights.publish"
                    },
                )))
                .child(self.targets[0].0.display().to_string());
        }
        if matches!(e.form, Form::Comment | Form::Limit) {
            form = form
                .child(caption(if e.form == Form::Comment {
                    "rights.comment"
                } else {
                    "rights.limit_help"
                }))
                .child(field(&e.account, w, cx));
        }
        if matches!(e.form, Form::Publish | Form::PublishAdvanced) {
            form = form
                .child(caption("rights.share_name"))
                .child(field(&e.name, w, cx));
        }
        if e.form == Form::PublishAdvanced {
            form = form
                .child(caption("rights.comment"))
                .child(field(&e.comment, w, cx))
                .child(caption("rights.limit_help"))
                .child(field(&e.limit, w, cx));
        }
        if matches!(e.form, Form::Publish | Form::PublishAdvanced | Form::Cache) {
            form = self.share_options(form, e, w, cx);
        }
        if matches!(e.form, Form::Rule(_) | Form::Owner) {
            form = form
                .child(caption(if e.form == Form::Owner {
                    "rights.owner_label"
                } else {
                    "rights.account"
                }))
                .child(field(&e.account, w, cx));
        }
        if matches!(e.form, Form::Rule(_)) {
            let mut levels = row();
            for (i, (mask, key)) in [
                (
                    access::READ,
                    if sharing {
                        "props.read"
                    } else {
                        "props.execute"
                    },
                ),
                (access::CHANGE, "props.modify"),
                (access::FULL, "props.full"),
            ]
            .into_iter()
            .enumerate()
            {
                levels = levels.child(
                    Button::new(("acl-level", i), caption(key))
                        .in_row()
                        .key_stop()
                        .variant(if e.mask == mask {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Standard
                        })
                        .disabled(e.saving)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(e) = &mut v.access_editor {
                                e.mask = mask;
                            }
                            cx.notify();
                        })),
                );
            }
            form = form.child(levels);
            if !matches!(e.form, Form::Publish | Form::PublishAdvanced) {
                let mut types = row();
                for (i, key) in ["props.allow", "props.deny"].into_iter().enumerate() {
                    let deny = i == 1;
                    types = types.child(
                        Button::new(("ace-type", i), caption(key))
                            .in_row()
                            .key_stop()
                            .variant(if e.deny == deny {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Standard
                            })
                            .disabled(e.saving)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(e) = &mut v.access_editor {
                                    e.deny = deny;
                                }
                                cx.notify();
                            })),
                    );
                }
                form = form.child(types);
                if !sharing {
                    let mut bits = row();
                    for &(bit, key) in if e.advanced { RIGHTS } else { BASIC_RIGHTS } {
                        if key == "props.list" && !self.targets[0].1 {
                            continue;
                        }
                        let label = caption(key);
                        bits = bits.child(
                            Checkbox::new(
                                ("access-bit", bit as usize),
                                label.clone(),
                                specific(e.mask) & bit == bit,
                            )
                            .key_stop()
                            .disabled(e.saving)
                            .child(label)
                            .on_toggle({
                                let entity = cx.weak_entity();
                                move |on, _, cx| {
                                    let _ = entity.update(cx, |v, cx| {
                                        if let Some(e) = &mut v.access_editor {
                                            if on {
                                                e.mask = specific(e.mask) | bit
                                            } else {
                                                // Read-control and synchronize are shared by the basic grants.
                                                let remove = if !e.advanced && bit != access::FULL {
                                                    bit & !0x120000
                                                } else {
                                                    bit
                                                };
                                                e.mask = specific(e.mask) & !remove
                                            }
                                        }
                                        cx.notify();
                                    });
                                }
                            }),
                        );
                    }
                    form = form.child(self.advanced_button(e, cx));
                    form = form.child(bits);
                    if self.targets[0].1 {
                        form = form.child(self.scope_editor(e, cx));
                    }
                }
            }
        }
        match e.form {
            Form::Remove(i) => {
                if let Some(r) = e.data.as_ref().and_then(|d| d.rules.get(i)) {
                    form = form.child(format!(
                        "{} · {} · {}",
                        caption("openwith.remove"),
                        if r.name.is_empty() { &r.sid } else { &r.name },
                        if self.page == PropertyPage::Security && self.targets[0].1 {
                            scope(r.flags)
                        } else if self.page == PropertyPage::Security {
                            caption("props.permissions")
                        } else {
                            level(r.mask)
                        }
                    ));
                }
            }
            Form::Unpublish => {
                form = form.child(format!(
                    "{} · {}",
                    caption("rights.stop"),
                    e.share.as_deref().unwrap_or_default()
                ))
            }
            Form::Inheritance => {
                form = form.child(caption(if e.data.as_ref().unwrap().protected {
                    "rights.enable_inherit"
                } else {
                    "rights.copy_inherited"
                }))
            }
            _ => {}
        }
        let mut buttons = row().justify_end();
        if e.loaded {
            buttons = buttons.child(open("access-cancel", "props.cancel", Form::List, cx));
        }
        buttons = buttons.child(
            Button::new("access-apply", caption("props.apply"))
                .in_row()
                .key_stop()
                .disabled(
                    e.saving
                        || (e.form == Form::Cache
                            && e.data
                                .as_ref()
                                .and_then(|d| d.share.as_ref())
                                .is_none_or(|s| s.2 == e.cache)),
                )
                .on_click(cx.listener(|v, _, window, cx| v.save_access(window, cx))),
        );
        body.child(form.child(buttons)).into_any_element()
    }
}
fn short_name(name: &str) -> &str {
    name.rsplit('\\').next().unwrap_or(name)
}
fn principal(rule: &access::Rule) -> String {
    if !rule.name.is_empty() {
        short_name(&rule.name).to_owned()
    } else if !rule.sid.is_empty() {
        caption("rights.unknown")
    } else {
        caption("props.special")
    }
}
fn scope(flags: u8) -> String {
    let key = match flags & 11 {
        0 => "rights.this_folder",
        1 => "rights.scope_files",
        2 => "rights.scope_dirs",
        3 => "rights.scope_all",
        9 => "rights.child_files",
        10 => "rights.child_dirs",
        11 => "rights.children",
        _ => "rights.this_folder",
    };
    if flags & 4 != 0 {
        format!("{} · {}", caption(key), caption("rights.one_level"))
    } else {
        caption(key)
    }
}
impl Properties {
    fn scope_editor(&self, e: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let mut scope = row();
        for (bit, key) in [
            (1u8, "rights.child_files"),
            (2, "rights.child_dirs"),
            (8, "rights.only_children"),
            (4, "rights.one_level"),
        ] {
            let label = caption(key);
            scope = scope.child(
                Checkbox::new(
                    ("inherit-bit", bit as usize),
                    label.clone(),
                    e.flags & bit != 0,
                )
                .key_stop()
                .disabled(e.saving || (bit & 12 != 0 && e.flags & 3 == 0))
                .child(label)
                .on_toggle({
                    let entity = cx.weak_entity();
                    move |on, _, cx| {
                        let _ = entity.update(cx, |v, cx| {
                            if let Some(e) = &mut v.access_editor {
                                if on {
                                    e.flags |= bit
                                } else {
                                    e.flags &= !bit
                                }
                                if e.flags & 3 == 0 {
                                    e.flags &= !12;
                                }
                            }
                            cx.notify();
                        });
                    }
                }),
            );
        }
        stack()
            .child(
                div()
                    .text_color(theme::text_muted())
                    .child(caption("rights.applies")),
            )
            .child(scope)
            .into_any_element()
    }

    fn advanced_button(&self, e: &Editor, cx: &mut Context<Self>) -> AnyElement {
        Button::new(
            "access-advanced",
            caption(if e.advanced {
                "rights.basic"
            } else {
                "props.special"
            }),
        )
        .variant(ButtonVariant::Subtle)
        .in_row()
        .key_stop()
        .on_click(cx.listener(|v, _, _, cx| {
            if let Some(e) = &mut v.access_editor {
                e.advanced = !e.advanced;
            }
            cx.notify();
        }))
        .into_any_element()
    }

    fn permission_browser(
        &self,
        data: &Access,
        e: &Editor,
        sharing: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact = f32::from(w.bounds().size.width) < 600.;
        let mut groups: Vec<Vec<usize>> = vec![];
        let mut by_sid = std::collections::HashMap::new();
        for (index, r) in data.rules.iter().enumerate() {
            let group = if r.sid.is_empty() {
                groups.len()
            } else {
                *by_sid.entry(&r.sid).or_insert(groups.len())
            };
            if group == groups.len() {
                groups.push(vec![])
            }
            groups[group].push(index);
        }
        let mut name_counts = std::collections::HashMap::new();
        for group in &groups {
            *name_counts
                .entry(principal(&data.rules[group[0]]))
                .or_insert(0) += 1;
        }
        let editing = matches!(e.form, Form::Permissions(_));
        let current = e.selected.min(data.rules.len().saturating_sub(1));
        let list = div()
            .id("principal-list")
            .a11y(gpui::Role::ListBox, caption("props.principals"))
            .overflow_y_scroll()
            .max_h(theme::scaled_px(if compact { 132. } else { 320. }))
            .children(groups.iter().map(|indices| {
                let first = indices[0];
                let r = &data.rules[first];
                let selected = indices.contains(&current);
                let name = principal(r);
                let tip = if r.name.is_empty() {
                    r.sid.clone()
                } else {
                    r.name.clone()
                };
                let ambiguous = name_counts[&name] > 1;
                div()
                    .id(("principal", first))
                    .debug_selector(move || format!("principal-{first}"))
                    .a11y(gpui::Role::ListBoxOption, tip.clone())
                    .aria_selected(selected)
                    .key_stop()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .px(theme::s_8())
                    .py(theme::s_6())
                    .rounded(theme::r_8())
                    .cursor_pointer()
                    .when(selected, |d| d.bg(theme::selection()))
                    .when(!selected, |d| d.hover(|h| h.bg(theme::wash())))
                    .child(
                        gpui::svg()
                            .path(Icon::KfUser.path())
                            .size(theme::s_16())
                            .flex_none()
                            .text_color(if selected {
                                theme::signal()
                            } else {
                                theme::text_muted()
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(div().truncate().child(name))
                            .when(ambiguous, |d| {
                                d.child(
                                    div()
                                        .truncate()
                                        .text_size(theme::fs_12())
                                        .text_color(theme::text_muted())
                                        .child(tip.clone()),
                                )
                            }),
                    )
                    .tooltip(crate::workspace::tooltip(tip))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(e) = &mut v.access_editor {
                            if editing || e.saving {
                                return;
                            }
                            e.selected = first;
                            e.advanced = false;
                        }
                        cx.notify();
                    }))
            }));
        let left = card()
            .min_w_0()
            .when(!compact, |d| d.w(theme::scaled_px(224.)).flex_none())
            .child(
                div()
                    .font_weight(theme::FW_STRONG)
                    .child(caption("props.principals")),
            )
            .child(list)
            .when(!data.unrestricted && !editing, |d| {
                d.child(
                    Button::new("rule-add", caption("rights.add_rule"))
                        .key_stop()
                        .in_row()
                        .on_click(cx.listener(|v, _, window, cx| {
                            v.access_form(Form::Rule(None), window, cx)
                        })),
                )
            });
        let mut right = card().flex_1().min_w_0();
        if let Some(r) = data.rules.get(current) {
            let mut head = div()
                .flex()
                .justify_between()
                .items_center()
                .gap(theme::s_8())
                .child(
                    div()
                        .font_weight(theme::FW_STRONG)
                        .min_w_0()
                        .truncate()
                        .child(principal(r)),
                );
            if !editing && r.editable() {
                head = head.child(
                    row()
                        .gap(theme::s_4())
                        .child(
                            Button::new("rule-edit", caption("rights.edit"))
                                .in_row()
                                .key_stop()
                                .on_click(cx.listener(move |v, _, window, cx| {
                                    v.access_form(
                                        if sharing {
                                            Form::Rule(Some(current))
                                        } else {
                                            Form::Permissions(current)
                                        },
                                        window,
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            Button::new("rule-remove", caption("openwith.remove"))
                                .variant(ButtonVariant::Subtle)
                                .in_row()
                                .key_stop()
                                .on_click(cx.listener(move |v, _, window, cx| {
                                    v.access_form(Form::Remove(current), window, cx)
                                })),
                        ),
                );
            } else if !editing && r.flags & 16 != 0 {
                head = head.child(
                    row()
                        .text_color(theme::text_muted())
                        .child(gpui::svg().path(Icon::Lock.path()).size(theme::s_12()))
                        .child(
                            div()
                                .id("acl-inheritance-help")
                                .child(caption("rights.inherited"))
                                .tooltip(crate::workspace::tooltip(caption(
                                    "rights.inherited_help",
                                ))),
                        )
                        .when(!sharing && r.kind <= 1 && !data.protected, |d| {
                            d.child(
                                Button::new("rule-edit-inherited", caption("rights.edit"))
                                    .in_row()
                                    .key_stop()
                                    .on_click(cx.listener(move |v, _, window, cx| {
                                        v.access_form(Form::Permissions(current), window, cx)
                                    })),
                            )
                        }),
                );
            }
            right = right.child(head);
            if let Some(group) = groups.iter().find(|g| g.contains(&current)) {
                let mut entries = Vec::new();
                for &i in group {
                    if sharing || !entries.iter().any(|&entry| data.same_scope(entry, i)) {
                        entries.push(i);
                    }
                }
                if entries.len() > 1 {
                    let mut tabs = row().gap(theme::s_4());
                    for &i in &entries {
                        let item = &data.rules[i];
                        let selected = if sharing {
                            i == current
                        } else {
                            data.same_scope(current, i)
                        };
                        let origin = caption(if item.flags & 16 != 0 {
                            "rights.inherited"
                        } else {
                            "rights.explicit"
                        });
                        let action = caption(if item.kind == 1 {
                            "props.deny"
                        } else {
                            "props.allow"
                        });
                        let label = if sharing {
                            format!("{action} · {}", level(item.mask))
                        } else if item.kind > 1 {
                            caption("props.special")
                        } else if self.targets[0].1 {
                            format!("{origin} · {}", scope(item.flags))
                        } else {
                            origin
                        };
                        let help = caption(if item.flags & 16 != 0 {
                            "rights.inherited_help"
                        } else {
                            "rights.explicit_help"
                        });
                        let tip = format!("{label}\n{help}\n{}", item.sid);
                        tabs = tabs.child(
                            Button::new(("acl-scope", i), label)
                                .tooltip(crate::workspace::tooltip(tip))
                                .disabled(editing || e.saving)
                                .variant(if selected {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Standard
                                })
                                .in_row()
                                .key_stop()
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if let Some(e) = &mut v.access_editor {
                                        e.selected = i;
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    right = right
                        .child(
                            div()
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .child(caption("rights.entries")),
                        )
                        .child(tabs);
                } else if self.targets[0].1 && !sharing {
                    right = right.child(
                        div()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child(scope(r.flags)),
                    );
                }
            }
            if r.kind <= 1 {
                let col = |s: String| {
                    div()
                        .w(theme::scaled_px(76.))
                        .flex_none()
                        .text_center()
                        .child(s)
                };
                let mut table = stack().gap_0().child(
                    div()
                        .flex()
                        .pb(theme::s_4())
                        .text_color(theme::text_muted())
                        .text_size(theme::fs_12())
                        .child(div().flex_1().child(caption("props.permissions")))
                        .child(col(caption("props.allow")))
                        .child(col(caption("props.deny"))),
                );
                let masks = if editing {
                    e.masks
                } else if sharing {
                    let mut m = access::PermissionMasks::default();
                    m.set(r.kind == 1, r.mask);
                    m
                } else {
                    data.masks(current)
                };
                let share_rights = &[
                    (access::READ, "props.read"),
                    (access::CHANGE, "props.modify"),
                    (access::FULL, "props.full"),
                ][..];
                let bits = if sharing {
                    share_rights
                } else if e.advanced {
                    RIGHTS
                } else {
                    BASIC_RIGHTS
                };
                for &(bit, key) in bits {
                    if key == "props.list" && !self.targets[0].1 {
                        continue;
                    }
                    table = table.child(
                        div()
                            .flex()
                            .items_center()
                            .py(theme::s_4())
                            .border_t_1()
                            .border_color(theme::line())
                            .child(div().flex_1().child(caption(key)))
                            .children([false, true].into_iter().map(|deny| {
                                let allow_bit = bit;
                                let deny_bit = if e.advanced {
                                    bit
                                } else if bit == 0x120116 {
                                    0x116 // Denying Write must still permit reading the ACL.
                                } else {
                                    bit & !0x100000
                                };
                                let bit = if deny { deny_bit } else { allow_bit };
                                let checked = specific(masks.get(deny)) & bit == bit;
                                let conflict =
                                    specific(masks.allow) & specific(masks.deny) & bit != 0;
                                let mixed = checked && conflict;
                                if !editing {
                                    return col(if mixed {
                                        "±".into()
                                    } else if checked {
                                        "✓".into()
                                    } else {
                                        "—".into()
                                    })
                                    .text_color(if checked {
                                        theme::signal()
                                    } else {
                                        theme::text_muted()
                                    })
                                    .into_any_element();
                                }
                                let entity = cx.weak_entity();
                                let action =
                                    caption(if deny { "props.deny" } else { "props.allow" });
                                let label = format!("{} · {}", caption(key), action);
                                let id = if deny {
                                    "permission-deny"
                                } else {
                                    "permission-allow"
                                };
                                let tip = format!(
                                    "{label}. {}",
                                    caption(if conflict {
                                        "rights.conflict_help"
                                    } else {
                                        "rights.choice_help"
                                    })
                                );
                                let state = if mixed {
                                    crate::components::CheckState::Mixed
                                } else {
                                    checked.into()
                                };
                                let check = Checkbox::new((id, bit as usize), label, state)
                                    .child(div())
                                    .key_stop()
                                    .disabled(e.saving)
                                    .on_toggle(move |on, _, cx| {
                                        let _ = entity.update(cx, |v, cx| {
                                            if let Some(e) = &mut v.access_editor {
                                                toggle_permission(
                                                    &mut e.masks,
                                                    deny,
                                                    on,
                                                    bit,
                                                    e.advanced,
                                                );
                                            }
                                            cx.notify();
                                        });
                                    });
                                div()
                                    .flex_none()
                                    .w(theme::scaled_px(76.))
                                    .flex()
                                    .justify_center()
                                    .id((if deny { "deny-tip" } else { "allow-tip" }, bit as usize))
                                    .tooltip(crate::workspace::tooltip(tip))
                                    .child(check)
                                    .into_any_element()
                            })),
                    );
                }
                right = right.child(table);
                if specific(masks.allow) & specific(masks.deny) != 0 {
                    right = right.child(
                        div()
                            .text_size(theme::fs_12())
                            .child(caption("rights.conflict_help")),
                    );
                }
                if editing {
                    if e.advanced && self.targets[0].1 {
                        right = right.child(self.scope_editor(e, cx));
                    }
                    let inherited = data.requires_conversion(current, e.masks, e.flags);
                    if inherited {
                        right = right.child(
                            div()
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .child(caption("rights.copy_inherited")),
                        );
                    }
                }
                if !sharing {
                    right = right.child(row().child(self.advanced_button(e, cx)));
                }
            } else {
                right = right.child(caption("props.special"));
            }
        } else {
            right = right.child(caption(if data.unrestricted {
                "rights.unrestricted"
            } else {
                "props.no_entries"
            }));
        }
        div()
            .flex()
            .items_start()
            .when(compact, |d| d.flex_col().items_stretch())
            .gap(theme::s_12())
            .child(left)
            .child(right)
            .into_any_element()
    }
}
