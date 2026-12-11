//! A standard Arke workspace in the role of a file or folder chooser.

#[cfg(windows)]
mod internal;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod service;
#[cfg(windows)]
pub(crate) use internal::choose_file;
#[cfg(windows)]
use internal::{form, form_mut};

#[cfg(windows)]
pub(crate) use service::{start, stop, watching};

#[cfg(not(windows))]
pub(crate) fn start(_: &crate::explorer::Services, _: &mut gpui::App) -> bool {
    false
}

#[cfg(not(windows))]
pub(crate) fn watching(_: &gpui::App) -> bool {
    false
}

pub(crate) fn is_picker_window(_window: gpui::WindowId, _cx: &gpui::App) -> bool {
    #[cfg(windows)]
    if let Some(picker) = form(_window, _cx) {
        return picker.window == Some(_window);
    }
    false
}

#[cfg(windows)]
pub(crate) fn register_window(window: gpui::WindowId, cx: &mut App) {
    if !internal::register(window, cx) {
        cx.update_global::<Picker, _>(|picker, _| picker.window = Some(window));
    }
}

#[cfg(windows)]
use gpui::{App, Context, Div, Entity, Global, Subscription, Window, div, prelude::*};
#[cfg(windows)]
use rust_i18n::t;
#[cfg(windows)]
use std::borrow::Cow;
#[cfg(windows)]
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::components::{Button, ButtonSize, ButtonVariant, Dropdown, DropdownOption, field};
#[cfg(windows)]
use crate::text_input::{InputEvent, TextInput};
use crate::workspace::Workspace;
#[cfg(windows)]
use crate::{explorer::Explorer, theme};

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    File,
    Folder,
}

#[cfg(windows)]
struct OpenDialog {
    mode: Mode,
    types: Vec<FileType>,
    selected: usize,
    initial_name: String,
    initial_folder: Option<PathBuf>,
    placement: Option<native::Placement>,
}

#[cfg(windows)]
#[derive(Clone)]
struct FileType {
    title: String,
    native: Option<usize>,
    suffixes: std::sync::Arc<[String]>,
    all_files: bool,
}

#[cfg(windows)]
impl FileType {
    fn new(title: String, native: Option<usize>) -> Self {
        let tokens =
            title.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ';' | ',' | '|'));
        let trimmed = title.trim();
        let all_files = tokens.clone().any(|token| matches!(token, "*.*" | ".*"))
            || trimmed == "*"
            || trimmed.ends_with("(*)")
            || trimmed.eq_ignore_ascii_case("all files");
        let suffixes = if all_files {
            std::sync::Arc::default()
        } else {
            tokens
                .filter_map(|word| word.strip_prefix("*.").or_else(|| word.strip_prefix('.')))
                .filter(|ext| !ext.is_empty())
                .map(str::to_lowercase)
                .collect()
        };
        Self {
            title,
            native,
            suffixes,
            all_files,
        }
    }

    fn native(title: String, index: usize) -> Self {
        Self::new(title, Some(index))
    }

    fn type_name(&self) -> &str {
        let title = self.title.trim();
        title
            .rsplit_once('(')
            .filter(|(_, masks)| masks.ends_with(')') && masks.contains("*."))
            .map_or(title, |(name, _)| name.trim_end())
    }

    fn caption(&self, locale: &str) -> Cow<'_, str> {
        if self.all_files {
            return t!("file_dialog.all_files", locale = locale);
        }
        let name = self.type_name();
        let normalized = name.to_ascii_lowercase();
        let key = match normalized.as_str() {
            "image files" | "images" | "picture files" | "pictures" => "filter.type_image",
            "audio files" | "audio" | "sound files" => "filter.type_audio",
            "video files" | "video" | "videos" | "movie files" => "filter.type_video",
            "document files" | "documents" => "filter.type_document",
            "text files" | "plain text files" => "file_dialog.text_files",
            "archive files" | "archives" | "compressed files" => "filter.type_archive",
            "source files" | "source code" => "filter.type_code",
            "applications" | "application files" | "program files" => "filter.type_app",
            "all supported files" | "supported files" | "all supported formats" => {
                "file_dialog.supported_files"
            }
            "custom" | "custom files" => "file_dialog.custom_files",
            "" | "files" => "file_dialog.files",
            _ => "",
        };
        if !key.is_empty() {
            t!(key, locale = locale)
        } else if let Some(format) = normalized.strip_suffix(" files")
            && (self.suffixes.iter().any(|suffix| suffix == format)
                || arke_core::filetype::kind_for_extension(format)
                    != arke_core::filetype::FileKind::Other)
        {
            let format = &name[..format.len()];
            t!("file_dialog.format_files", locale = locale, format = format)
        } else {
            Cow::Borrowed(name)
        }
    }

    fn masks(&self) -> impl Iterator<Item = String> + '_ {
        self.suffixes.iter().map(|suffix| format!("*.{suffix}"))
    }
}

#[cfg(windows)]
fn picker_file_types(native: &[FileType]) -> Vec<FileType> {
    let mut types = native.to_vec();
    if !native.iter().any(|kind| kind.all_files) {
        types.push(FileType::new("*.*".into(), None));
    }
    if native.iter().all(|kind| kind.all_files) {
        types.extend(
            [
                "Images (*.png; *.jpg; *.jpeg; *.webp; *.gif; *.svg)",
                "Archives (*.zip; *.7z; *.rar; *.tar.gz)",
                "Documents (*.pdf; *.docx; *.txt; *.xlsx)",
            ]
            .into_iter()
            .map(|title| FileType::new(title.to_owned(), None)),
        );
    }
    types
}

#[cfg(windows)]
fn picker_type_captions(types: &[FileType], locale: &str) -> Vec<String> {
    let captions: Vec<_> = types.iter().map(|kind| kind.caption(locale)).collect();
    let mut seen = std::collections::HashMap::new();
    captions
        .iter()
        .zip(types)
        .map(|(caption, kind)| {
            let same_row = captions.iter().zip(types).filter(|(other, other_kind)| {
                *other == caption && other_kind.suffixes == kind.suffixes
            });
            if same_row.count() <= 1 {
                return caption.to_string();
            }
            let position = seen
                .entry((caption.as_ref(), kind.suffixes.as_ref()))
                .or_insert(0);
            *position += 1;
            format!("{caption} · {position}")
        })
        .collect()
}

#[cfg(windows)]
pub(crate) struct TypeFilter {
    rule: FilterRule,
    cache: std::cell::RefCell<Option<FilteredEntries>>,
}

#[cfg(windows)]
enum FilterRule {
    Folders,
    Extensions(std::sync::Arc<[String]>),
}

#[cfg(windows)]
type FilteredEntries = (
    std::sync::Arc<Vec<arke_core::Entry>>,
    std::sync::Arc<Vec<arke_core::Entry>>,
);

#[cfg(windows)]
impl TypeFilter {
    pub(crate) fn apply(
        &self,
        entries: std::sync::Arc<Vec<arke_core::Entry>>,
    ) -> std::sync::Arc<Vec<arke_core::Entry>> {
        use std::sync::Arc;
        let mut cache = self.cache.borrow_mut();
        if let Some((source, filtered)) = cache.as_ref()
            && Arc::ptr_eq(source, &entries)
        {
            return Arc::clone(filtered);
        }
        let filtered = Arc::new(
            entries
                .iter()
                .filter(|entry| match &self.rule {
                    FilterRule::Folders => entry.is_dir_like(),
                    FilterRule::Extensions(suffixes) => {
                        entry.is_dir_like() || matches_suffixes(&entry.name, suffixes)
                    }
                })
                .cloned()
                .collect(),
        );
        *cache = Some((entries, Arc::clone(&filtered)));
        filtered
    }
}

#[cfg(windows)]
fn matches_suffixes(name: &str, suffixes: &[String]) -> bool {
    if suffixes.is_empty() {
        return true;
    }
    let name = name.to_lowercase();
    suffixes.iter().any(|suffix| {
        name.strip_suffix(suffix)
            .is_some_and(|stem| stem.ends_with('.'))
    })
}

#[cfg(windows)]
pub(crate) fn active_filter(window: gpui::WindowId, cx: &App) -> Option<TypeFilter> {
    if !is_picker_window(window, cx) {
        return None;
    }
    let picker = form(window, cx)?;
    let rule = if picker.mode == Mode::Folder {
        FilterRule::Folders
    } else {
        let kind = picker.types.get(picker.selected)?;
        if kind.suffixes.is_empty() {
            return None;
        }
        FilterRule::Extensions(kind.suffixes.clone())
    };
    Some(TypeFilter {
        rule,
        cache: std::cell::RefCell::default(),
    })
}

pub(crate) fn folders_only(_window: gpui::WindowId, _cx: &gpui::App) -> bool {
    #[cfg(windows)]
    if let Some(picker) = form(_window, _cx) {
        return picker.window == Some(_window) && picker.mode == Mode::Folder;
    }
    false
}

#[cfg(windows)]
struct Picker {
    request: Request,
    form: Form,
}

#[cfg(windows)]
impl std::ops::Deref for Picker {
    type Target = Form;
    fn deref(&self) -> &Form {
        &self.form
    }
}
#[cfg(windows)]
impl std::ops::DerefMut for Picker {
    fn deref_mut(&mut self) -> &mut Form {
        &mut self.form
    }
}
#[cfg(windows)]
struct Form {
    mode: Mode,
    name: Entity<TextInput>,
    types: Vec<FileType>,
    selected: usize,
    selected_path: Option<PathBuf>,
    drop_open: bool,
    sending: bool,
    ready: bool,
    error: Option<&'static str>,
    window: Option<gpui::WindowId>,
    input: Option<Subscription>,
}

#[cfg(windows)]
struct Request {
    dialog: native::Dialog,
    caller: Option<native::Caller>,
    commands: flume::Sender<native::Command>,
}

#[cfg(windows)]
impl Request {
    fn open(
        &self,
        path: PathBuf,
        filter: Option<usize>,
        reply: flume::Sender<Result<(), &'static str>>,
    ) -> bool {
        self.commands
            .send(native::Command::Open {
                dialog: self.dialog,
                path,
                filter,
                reply,
            })
            .is_ok()
    }

    fn give_back(&self) {
        let _ = self.commands.send(native::Command::Restore(self.dialog));
    }

    fn picker_closed(&self) {
        let _ = self
            .commands
            .send(native::Command::PickerClosed(self.dialog, self.caller));
    }
}

#[cfg(windows)]
impl Global for Picker {}

#[cfg(windows)]
impl Picker {
    fn new(open: &OpenDialog, request: Request, cx: &mut App) -> Self {
        Self {
            request,
            form: Form::new(open, cx),
        }
    }
}
#[cfg(windows)]
impl Form {
    fn new(open: &OpenDialog, cx: &mut App) -> Self {
        let name = cx.new(|cx| {
            let mut field = TextInput::new("", cx).key_stop();
            field.set_text(open.initial_name.clone(), cx);
            field
        });
        let types = match open.mode {
            Mode::File => picker_file_types(&open.types),
            Mode::Folder => Vec::new(),
        };
        Self {
            mode: open.mode,
            name,
            types,
            selected: open.selected,
            selected_path: None,
            drop_open: false,
            sending: false,
            ready: false,
            error: None,
            window: None,
            input: None,
        }
    }
}

#[cfg(windows)]
fn local_path(path: &Path) -> bool {
    path.is_absolute()
        && !arke_core::remote::is_remote(path)
        && crate::archive_browser::Location::parse(path).is_none()
}

/// Handles Open in a picker. The regular file manager keeps its usual Open actions.
#[cfg(windows)]
pub(crate) fn submit(window: gpui::WindowId, cx: &mut App, paths: &[PathBuf]) -> bool {
    if internal::submit(window, cx, paths) {
        return true;
    }
    let Some(picker) = cx
        .try_global::<Picker>()
        .filter(|picker| picker.window == Some(window))
    else {
        return false;
    };
    if !picker.ready || picker.sending || paths.is_empty() {
        return true;
    }
    let mode = picker.mode;
    let [path] = paths else {
        let message = match mode {
            Mode::File => "file_dialog.one_file",
            Mode::Folder => "file_dialog.one_folder",
        };
        show_error(message, cx);
        return true;
    };
    if !local_path(path) {
        let message = match mode {
            Mode::File => "file_dialog.local_file",
            Mode::Folder => "file_dialog.local_folder",
        };
        show_error(message, cx);
        return true;
    }
    let target = picker.request.dialog;
    let filter = picker
        .types
        .get(picker.selected)
        .and_then(|kind| kind.native);
    let (reply, result) = flume::bounded(1);
    if !picker.request.open(path.clone(), filter, reply) {
        show_error("file_dialog.closed", cx);
        return true;
    }
    cx.update_global::<Picker, _>(|picker, _| {
        picker.error = None;
        picker.sending = true;
    });
    cx.spawn(async move |cx| {
        let result = result.recv_async().await;
        cx.update(|cx| {
            if cx
                .try_global::<Picker>()
                .is_none_or(|picker| picker.request.dialog != target)
            {
                return;
            }
            match result {
                Ok(Ok(())) => service::close_picker(cx),
                Ok(Err(message)) => show_error(message, cx),
                Err(_) => show_error("file_dialog.closed", cx),
            }
        });
    })
    .detach();
    cx.refresh_windows();
    true
}

#[cfg(not(windows))]
pub(crate) fn submit(_: gpui::WindowId, _: &mut gpui::App, _: &[std::path::PathBuf]) -> bool {
    false
}

#[cfg(windows)]
fn show_error(message: &'static str, cx: &mut App) {
    cx.update_global::<Picker, _>(|picker, _| {
        picker.error = Some(message);
        picker.sending = false;
    });
    cx.refresh_windows();
}

#[cfg(windows)]
fn single_selection(explorer: &Explorer, mode: Mode) -> Option<PathBuf> {
    let mut paths = explorer
        .menu_targets()
        .into_iter()
        .filter_map(|(path, directory)| {
            (directory == (mode == Mode::Folder) && local_path(&path)).then_some(path)
        });
    let first = paths.next()?;
    paths.next().is_none().then_some(first)
}

#[cfg(windows)]
fn form_path(workspace: &Workspace, id: gpui::WindowId, cx: &App) -> Option<PathBuf> {
    let picker = form(id, cx)?;
    let input = picker.name.read(cx).text().trim();
    if let Some(path) = &picker.selected_path
        && selection_name(path) == input
    {
        return Some(path.clone());
    }
    let input = input
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(input);
    let explorer = workspace.active_view().read(cx);
    if input.is_empty() {
        return explorer
            .current_path()
            .filter(|path| {
                picker.mode == Mode::Folder
                    && Some(*path) == explorer.display_path()
                    && local_path(path)
                    && explorer.menu_targets().is_empty()
            })
            .map(Path::to_path_buf);
    }
    let path = PathBuf::from(input);
    if path.is_absolute() {
        return Some(path);
    }
    explorer.current_path().map(|folder| folder.join(path))
}

#[cfg(windows)]
fn selection_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

#[cfg(windows)]
fn confirm(workspace: &Workspace, id: gpui::WindowId, cx: &mut App) {
    if let Some(path) = form_path(workspace, id, cx) {
        submit(id, cx, &[path]);
    }
}

#[cfg(windows)]
fn choose_type(
    index: usize,
    id: gpui::WindowId,
    workspace: &Workspace,
    cx: &mut Context<Workspace>,
) {
    if let Some(picker) = form_mut(id, cx) {
        picker.selected = index;
        picker.drop_open = false;
    }
    workspace
        .active_view()
        .clone()
        .update(cx, Explorer::refresh_file_dialog_filter);
    cx.notify();
}

#[cfg(windows)]
pub(crate) fn bar(
    workspace: &Workspace,
    window: &Window,
    cx: &mut Context<Workspace>,
) -> Option<Div> {
    let id = window.window_handle().window_id();
    let picker = form(id, cx)?;
    let mode = picker.mode;
    let selected_path = single_selection(workspace.active_view().read(cx), mode);
    if selected_path != picker.selected_path {
        let name = picker.name.clone();
        if let Some(path) = &selected_path {
            let display = selection_name(path).into_owned();
            name.update(cx, |input, cx| input.set_text(display, cx));
        } else if let Some(path) = &form(id, cx)?.selected_path
            && selection_name(path) == name.read(cx).text()
        {
            name.update(cx, |input, cx| input.set_text("", cx));
        }
        form_mut(id, cx)?.selected_path = selected_path;
    }
    let picker = form(id, cx)?;
    let name = picker.name.clone();
    let ready = picker.ready && !picker.sending && form_path(workspace, id, cx).is_some();
    let error = picker.error;
    let type_name = t!("file_dialog.file_type");
    let filter_open = picker.drop_open;
    let type_index = picker.selected;
    let sending = picker.sending;
    let field_label = match mode {
        Mode::File => t!("file_dialog.file_name"),
        Mode::Folder => t!("file_dialog.folder"),
    };
    let confirm_label = match mode {
        Mode::File => t!("menu.open"),
        Mode::Folder => t!("file_dialog.select_folder"),
    };
    let captions = picker_type_captions(&picker.types, &rust_i18n::locale());
    let caption = captions.get(type_index).cloned().unwrap_or_default();
    let type_tip = picker.types.get(type_index).map(|kind| {
        let masks: Vec<_> = kind.masks().collect();
        if masks.is_empty() {
            caption.clone()
        } else {
            format!("{caption}\n{}", masks.join("; "))
        }
    });
    let filter_options = filter_open.then(|| {
        let panel = Dropdown::new("file-dialog-types", captions.len())
            .label(type_name.into_owned())
            .absolute()
            .bottom_full()
            .right_0()
            .w(theme::scaled_px(280.))
            .bg(gpui::Rgba {
                a: 1.0,
                ..theme::overlay()
            })
            .max_h(theme::scaled_px(260.))
            .scrolls(true)
            .children(captions.into_iter().zip(&picker.types).enumerate().map(
                |(index, (caption, kind))| {
                    let workspace = cx.weak_entity();
                    let masks: Vec<_> = kind.masks().collect();
                    let description = if masks.is_empty() {
                        caption.clone()
                    } else {
                        format!("{caption} ({})", masks.join("; "))
                    };
                    DropdownOption::new(("file-type", index), description)
                        .selector(format!("file-dialog-type-option-{index}"))
                        .h(gpui::Length::Auto)
                        .min_h(theme::h_ctl_md())
                        .py(theme::s_6())
                        .items_start()
                        .content(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(theme::s_2())
                                .child(div().whitespace_normal().child(caption))
                                .when(!masks.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .id(("file-dialog-type-masks", index))
                                            .debug_selector(move || {
                                                format!("file-dialog-type-masks-{index}")
                                            })
                                            .w_full()
                                            .flex()
                                            .flex_wrap()
                                            .gap_x(theme::s_6())
                                            .text_size(theme::fs_12())
                                            .text_color(theme::text_muted())
                                            .children(
                                                masks.into_iter().map(|mask| {
                                                    div().whitespace_normal().child(mask)
                                                }),
                                            ),
                                    )
                                }),
                        )
                        .selected(index == type_index)
                        .on_click(move |_, _, cx| {
                            let _ = workspace
                                .update(cx, |workspace, cx| choose_type(index, id, workspace, cx));
                        })
                },
            ))
            .into_div();
        // The footer paints its border after its children. The popup must cover that border.
        gpui::deferred(panel).with_priority(1)
    });
    Some(
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(theme::s_6())
            .px(theme::s_12())
            .py(theme::s_8())
            .border_t_1()
            .border_color(theme::line())
            .bg(theme::frame_solid())
            .children(error.map(|key| crate::components::error_line(t!(key).into_owned())))
            .child(
                div()
                    .flex()
                    .gap(theme::s_8())
                    .items_center()
                    .child(
                        div()
                            .w(theme::scaled_px(100.))
                            .child(field_label.into_owned()),
                    )
                    .child(
                        div()
                            .id("file-dialog-name")
                            .debug_selector(|| "file-dialog-name".to_owned())
                            .flex_1()
                            .min_w_0()
                            .child(field(&name, window, cx)),
                    )
                    .when(mode == Mode::File, |row| {
                        row.child(
                            div()
                                .relative()
                                .flex_none()
                                .w(theme::scaled_px(176.) + theme::s_8())
                                .child({
                                    let button =
                                        Button::new("file-dialog-type", format!("{caption}  ▾"))
                                            .w_full()
                                            .size(ButtonSize::Regular)
                                            .key_stop()
                                            .disabled(sending)
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                if let Some(picker) = form_mut(id, cx) {
                                                    picker.drop_open = !picker.drop_open;
                                                }
                                                cx.notify();
                                            }));
                                    if let Some(tip) = type_tip.filter(|_| !filter_open) {
                                        button.tooltip(crate::workspace::tooltip(tip))
                                    } else {
                                        button
                                    }
                                })
                                .children(filter_options),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap(theme::s_8())
                    .justify_end()
                    .child(
                        Button::new("file-dialog-open", confirm_label.into_owned())
                            .min_w(theme::scaled_px(88.))
                            .size(ButtonSize::Regular)
                            .key_stop()
                            .variant(ButtonVariant::Primary)
                            .disabled(!ready)
                            .on_click(
                                cx.listener(move |workspace, _, _, cx| confirm(workspace, id, cx)),
                            ),
                    )
                    .child(
                        Button::new("file-dialog-cancel", t!("confirm.cancel").into_owned())
                            .w(theme::scaled_px(88.))
                            .size(ButtonSize::Regular)
                            .key_stop()
                            .disabled(sending)
                            .on_click(cx.listener(|_, _, window, _| window.remove_window())),
                    ),
            ),
    )
}

#[cfg(not(windows))]
pub(crate) fn bar(
    _: &Workspace,
    _: &gpui::Window,
    _: &mut gpui::Context<Workspace>,
) -> Option<gpui::Div> {
    None
}

#[cfg(windows)]
fn bind_name(_: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    use gpui::Focusable as _;
    let id = window.window_handle().window_id();
    let Some(name) = form(id, cx).map(|p| p.name.clone()) else {
        return;
    };
    let subscription =
        cx.subscribe_in(
            &name,
            window,
            move |workspace, _, event, window, cx| match event {
                InputEvent::Confirm => confirm(workspace, id, cx),
                InputEvent::Cancel => window.remove_window(),
                InputEvent::Changed => cx.notify(),
            },
        );
    window.focus(&name.focus_handle(cx), cx);
    if let Some(picker) = form_mut(id, cx) {
        picker.input = Some(subscription);
    }
}

#[cfg(all(test, windows))]
pub(crate) fn set_test_picker(cx: &mut App) -> impl FnOnce() -> bool + use<> {
    let observed = test_picker(Mode::File, cx);
    move || {
        matches!(observed.try_recv(), Ok(native::Command::PickerClosed(_, _)))
            && observed.is_empty()
    }
}

#[cfg(all(test, windows))]
pub(crate) fn set_test_folder_picker(cx: &mut App) -> impl FnOnce() -> Option<PathBuf> + use<> {
    let observed = test_picker(Mode::Folder, cx);
    cx.update_global::<Picker, _>(|picker, _| picker.ready = true);
    move || match observed.try_recv() {
        Ok(native::Command::Open {
            path, filter: None, ..
        }) => Some(path),
        _ => None,
    }
}

#[cfg(all(test, windows))]
fn test_picker(mode: Mode, cx: &mut App) -> flume::Receiver<native::Command> {
    let open = OpenDialog {
        mode,
        types: Vec::new(),
        selected: 0,
        initial_name: String::new(),
        initial_folder: None,
        placement: None,
    };
    let (commands, observed) = flume::unbounded();
    let picker = Picker::new(
        &open,
        Request {
            dialog: native::Dialog::test_dialog(),
            caller: None,
            commands,
        },
        cx,
    );
    cx.set_global(picker);
    observed
}

#[cfg(all(test, windows))]
pub(crate) fn observe_test_picker_window(window: gpui::WindowId, cx: &mut App) {
    cx.update_global::<Picker, _>(|picker, _| picker.window = Some(window));
    service::observe_picker_close(cx).detach();
}

#[cfg(all(test, windows))]
#[test]
fn filters_use_extensions_and_keep_compound_suffixes() {
    let files = FileType::native("Archives (*.ZIP; *.tar.gz)".into(), 2);
    assert!(matches_suffixes("📁.TAR.GZ", &files.suffixes));
    assert!(matches_suffixes("report.zip", &files.suffixes));
    assert!(!matches_suffixes("report.jpeg", &files.suffixes));
    assert!(!matches_suffixes("report.notzip", &files.suffixes));
    assert!(
        FileType::new("All files (*.*)".into(), None)
            .suffixes
            .is_empty()
    );
}

#[cfg(all(test, windows))]
#[test]
fn file_dialog_localizes_the_native_all_files_filter() {
    for title in [
        "All files (*.*)",
        "All Files",
        "Any file (*)",
        "All files(*.*)",
    ] {
        let kind = FileType::native(title.into(), 2);
        assert_eq!(kind.caption("ru"), "Все файлы");
        assert!(kind.suffixes.is_empty());
        assert_eq!(kind.native, Some(2));
    }
}

#[cfg(all(test, windows))]
#[test]
fn file_dialog_localizes_native_type_captions_without_changing_their_filters() {
    for (title, expected) in [
        ("Image files", "Изображения"),
        ("IMAGE FILES (*.PNG; *.jpg)", "Изображения"),
        ("Audio files", "Аудио"),
        ("Video files", "Видео"),
        ("Text files (*.txt)", "Текстовые файлы"),
        ("PDF files (*.pdf)", "Файлы PDF"),
        ("All supported files", "Все поддерживаемые файлы"),
        ("Custom (*.png)", "Пользовательские типы файлов"),
        ("Acme project (*.acme)", "Acme project"),
    ] {
        let kind = FileType::native(title.into(), 2);
        assert_eq!(kind.caption("ru"), expected);
        assert_eq!(kind.title, title);
        assert_eq!(kind.native, Some(2));
    }
    let images = FileType::native("Image files (*.PNG; *.jpg)".into(), 1);
    assert_eq!(images.caption("de"), "Bilder");
    assert_eq!(images.caption("fr"), "Images");
    assert_eq!(&*images.suffixes, ["png", "jpg"]);
}

#[cfg(all(test, windows))]
#[test]
fn file_dialog_lists_only_application_filters_and_all_files_when_types_are_supplied() {
    let image = FileType::native("Image files (*.png;*.jpg)".into(), 5);
    let all = FileType::native("All files (*.*)".into(), 7);
    let types = picker_file_types(std::slice::from_ref(&image));
    assert_eq!(
        picker_type_captions(&types, "ru"),
        ["Изображения", "Все файлы"]
    );
    assert_eq!(types[0].native, Some(5));
    assert_eq!(types[0].masks().collect::<Vec<_>>(), ["*.png", "*.jpg"]);
    assert_eq!(types[1].native, None);

    let types = picker_file_types(&[image, all.clone()]);
    assert_eq!(types.len(), 2);
    assert_eq!(types[1].native, Some(7));
    for fallback in [picker_file_types(&[]), picker_file_types(&[all])] {
        assert_eq!(
            picker_type_captions(&fallback, "ru"),
            ["Все файлы", "Изображения", "Архивы", "Документы"]
        );
    }
}

#[cfg(all(test, windows))]
#[test]
fn file_dialog_distinguishes_same_named_application_filters() {
    let types = [
        FileType::native("Image files (*.png; *.jpg)".into(), 1),
        FileType::native("Images (*.tif; *.bmp)".into(), 2),
    ];
    assert_eq!(
        picker_type_captions(&types, "ru"),
        ["Изображения", "Изображения"]
    );
    assert_eq!(types[0].masks().collect::<Vec<_>>(), ["*.png", "*.jpg"]);
    assert_eq!(types[1].masks().collect::<Vec<_>>(), ["*.tif", "*.bmp"]);
}

#[cfg(all(test, windows))]
#[test]
fn file_dialog_texts_cover_every_supported_language() {
    use rust_i18n::Backend as _;
    let backend = crate::texts::Packed;
    let english = backend.messages_for_locale("en").unwrap();
    let keys = english
        .iter()
        .filter(|(key, _)| key.starts_with("file_dialog."));
    let locales = backend.available_locales();
    for (key, _) in keys {
        for locale in &locales {
            assert!(backend.translate(locale, key).is_some(), "{locale}: {key}");
        }
    }
}
