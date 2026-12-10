//! A standard Arke workspace in the role of a file chooser.

#[cfg(windows)]
mod native;
#[cfg(windows)]
mod service;

#[cfg(windows)]
pub(crate) use service::run_cli;

#[cfg(windows)]
use gpui::{App, Context, Div, Entity, Global, Subscription, Window, div, prelude::*};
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
struct OpenDialog {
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

    fn caption<'a>(&'a self, all_files: &'a str) -> &'a str {
        if self.all_files {
            all_files
        } else if self.suffixes.len() > 1 {
            self.title
                .split_once(" (")
                .map_or(&self.title, |(caption, _)| caption)
        } else {
            &self.title
        }
    }
}

#[cfg(windows)]
pub(crate) struct TypeFilter {
    suffixes: std::sync::Arc<[String]>,
    cache: std::cell::RefCell<Option<FilteredEntries>>,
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
        if self.suffixes.is_empty() {
            return entries;
        }
        let mut cache = self.cache.borrow_mut();
        if let Some((source, filtered)) = cache.as_ref()
            && Arc::ptr_eq(source, &entries)
        {
            return Arc::clone(filtered);
        }
        let filtered = Arc::new(
            entries
                .iter()
                .filter(|entry| {
                    entry.is_dir_like() || matches_suffixes(&entry.name, &self.suffixes)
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
pub(crate) fn active_filter(cx: &App) -> Option<TypeFilter> {
    let picker = cx.try_global::<Picker>()?;
    let kind = picker.types.get(picker.selected)?;
    (!kind.suffixes.is_empty()).then(|| TypeFilter {
        suffixes: kind.suffixes.clone(),
        cache: std::cell::RefCell::default(),
    })
}

#[cfg(windows)]
struct Picker {
    request: Request,
    name: Entity<TextInput>,
    types: Vec<FileType>,
    selected: usize,
    selected_path: Option<PathBuf>,
    drop_open: bool,
    sending: bool,
    ready: bool,
    error: Option<String>,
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
        reply: flume::Sender<Result<(), String>>,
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
        let name = cx.new(|cx| {
            let mut field = TextInput::new("", cx).key_stop();
            field.set_text(open.initial_name.clone(), cx);
            field
        });
        let mut types = open.types.clone();
        types.extend(
            [
                ("*.*", None),
                (
                    label(
                        "Images (*.png; *.jpg; *.jpeg; *.webp; *.gif; *.svg)",
                        "Изображения (*.png; *.jpg; *.jpeg; *.webp; *.gif; *.svg)",
                    ),
                    None,
                ),
                (
                    label(
                        "Documents (*.pdf; *.docx; *.txt; *.xlsx)",
                        "Документы (*.pdf; *.docx; *.txt; *.xlsx)",
                    ),
                    None,
                ),
                (
                    label(
                        "Archives (*.zip; *.7z; *.rar; *.tar.gz)",
                        "Архивы (*.zip; *.7z; *.rar; *.tar.gz)",
                    ),
                    None,
                ),
            ]
            .into_iter()
            .map(|(title, native)| FileType::new(title.to_owned(), native))
            .filter(|kind| {
                !open.types.iter().any(|original| {
                    original.title == kind.title || (kind.all_files && original.all_files)
                })
            }),
        );
        Self {
            request,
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
fn label(english: &'static str, russian: &'static str) -> &'static str {
    if rust_i18n::locale().starts_with("ru") {
        russian
    } else {
        english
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
pub(crate) fn submit(cx: &mut App, paths: &[PathBuf]) -> bool {
    let Some(picker) = cx.try_global::<Picker>() else {
        return false;
    };
    if !picker.ready || picker.sending || paths.is_empty() {
        return true;
    }
    let [path] = paths else {
        show_error(label("Choose one file.", "Выбери один файл."), cx);
        return true;
    };
    if !local_path(path) {
        show_error(label("Choose a local file.", "Выбери локальный файл."), cx);
        return true;
    }
    let target = picker.request.dialog;
    let filter = picker
        .types
        .get(picker.selected)
        .and_then(|kind| kind.native);
    let (reply, result) = flume::bounded(1);
    if !picker.request.open(path.clone(), filter, reply) {
        show_error(
            label(
                "The file request has closed.",
                "Запрос выбора файла закрыт.",
            ),
            cx,
        );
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
                Err(_) => show_error(
                    label(
                        "The file request has closed.",
                        "Запрос выбора файла закрыт.",
                    ),
                    cx,
                ),
            }
        });
    })
    .detach();
    cx.refresh_windows();
    true
}

#[cfg(not(windows))]
pub(crate) fn submit(_: &mut gpui::App, _: &[std::path::PathBuf]) -> bool {
    false
}

#[cfg(windows)]
fn show_error(message: impl Into<String>, cx: &mut App) {
    cx.update_global::<Picker, _>(|picker, _| {
        picker.error = Some(message.into());
        picker.sending = false;
    });
    cx.refresh_windows();
}

#[cfg(windows)]
fn single_selection(explorer: &Explorer) -> Option<PathBuf> {
    let mut files = explorer
        .menu_targets()
        .into_iter()
        .filter_map(|(path, directory)| (!directory && local_path(&path)).then_some(path));
    let first = files.next()?;
    files.next().is_none().then_some(first)
}

#[cfg(windows)]
fn form_path(workspace: &Workspace, cx: &App) -> Option<PathBuf> {
    let picker = cx.try_global::<Picker>()?;
    let input = picker.name.read(cx).text().trim();
    if let Some(path) = &picker.selected_path
        && path
            .file_name()
            .is_some_and(|name| name.to_string_lossy() == input)
    {
        return Some(path.clone());
    }
    let input = input
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(input);
    if input.is_empty() {
        return None;
    }
    let path = PathBuf::from(input);
    if path.is_absolute() {
        return Some(path);
    }
    workspace
        .active_view()
        .read(cx)
        .current_path()
        .map(|folder| folder.join(path))
}

#[cfg(windows)]
fn confirm(workspace: &Workspace, cx: &mut App) {
    if let Some(path) = form_path(workspace, cx) {
        submit(cx, &[path]);
    }
}

#[cfg(windows)]
fn choose_type(index: usize, workspace: &Workspace, cx: &mut Context<Workspace>) {
    cx.update_global::<Picker, _>(|picker, _| {
        picker.selected = index;
        picker.drop_open = false;
    });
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
    let picker = cx.try_global::<Picker>()?;
    if picker
        .window
        .is_some_and(|id| id != window.window_handle().window_id())
    {
        return None;
    }
    let selected_path = single_selection(workspace.active_view().read(cx));
    if selected_path != picker.selected_path {
        let name = picker.name.clone();
        if let Some(path) = &selected_path {
            let display = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            name.update(cx, |input, cx| input.set_text(display, cx));
        } else if let Some(path) = &cx.global::<Picker>().selected_path
            && path
                .file_name()
                .is_some_and(|old| old.to_string_lossy() == name.read(cx).text())
        {
            name.update(cx, |input, cx| input.set_text("", cx));
        }
        cx.update_global::<Picker, _>(|picker, _| picker.selected_path = selected_path);
    }
    let picker = cx.global::<Picker>();
    let name = picker.name.clone();
    let ready = picker.ready && !picker.sending && form_path(workspace, cx).is_some();
    let error = picker.error.clone();
    let type_name = label("Files of type", "Тип файлов");
    let types = picker.types.clone();
    let filter_open = picker.drop_open;
    let type_index = picker.selected;
    let sending = picker.sending;
    let all_files = rust_i18n::t!("file_dialog.all_files");
    let caption = types
        .get(type_index)
        .map_or("", |kind| kind.caption(&all_files))
        .to_owned();
    let filter_options = filter_open.then(|| {
        Dropdown::new("file-dialog-types", types.len())
            .label(type_name)
            .absolute()
            .bottom_full()
            .left_0()
            .right_0()
            .bg(gpui::Rgba {
                a: 1.0,
                ..theme::overlay()
            })
            .max_h(theme::scaled_px(260.))
            .scrolls(true)
            .children(types.into_iter().enumerate().map(|(index, kind)| {
                let workspace = cx.weak_entity();
                DropdownOption::new(("file-type", index), kind.caption(&all_files).to_owned())
                    .selected(index == type_index)
                    .on_click(move |_, _, cx| {
                        let _ =
                            workspace.update(cx, |workspace, cx| choose_type(index, workspace, cx));
                    })
            }))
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
            .children(error.map(crate::components::error_line))
            .child(
                div()
                    .flex()
                    .gap(theme::s_8())
                    .items_center()
                    .child(
                        div()
                            .w(theme::scaled_px(100.))
                            .child(label("File name", "Имя файла")),
                    )
                    .child(
                        div()
                            .id("file-dialog-name")
                            .debug_selector(|| "file-dialog-name".to_owned())
                            .flex_1()
                            .min_w_0()
                            .child(field(&name, window, cx)),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(theme::scaled_px(176.) + theme::s_8())
                            .child(
                                Button::new("file-dialog-type", format!("{caption}  ▾"))
                                    .w_full()
                                    .size(ButtonSize::Regular)
                                    .key_stop()
                                    .disabled(sending)
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.update_global::<Picker, _>(|picker, _| {
                                            picker.drop_open = !picker.drop_open
                                        });
                                        cx.notify();
                                    })),
                            )
                            .children(filter_options),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(theme::s_8())
                    .justify_end()
                    .child(
                        Button::new("file-dialog-open", label("Open", "Открыть"))
                            .w(theme::scaled_px(88.))
                            .size(ButtonSize::Regular)
                            .key_stop()
                            .variant(ButtonVariant::Primary)
                            .disabled(!ready)
                            .on_click(cx.listener(|workspace, _, _, cx| confirm(workspace, cx))),
                    )
                    .child(
                        Button::new("file-dialog-cancel", label("Cancel", "Отмена"))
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
    let name = cx.global::<Picker>().name.clone();
    let subscription = cx.subscribe_in(
        &name,
        window,
        |workspace, _, event, window, cx| match event {
            InputEvent::Confirm => confirm(workspace, cx),
            InputEvent::Cancel => window.remove_window(),
            InputEvent::Changed => cx.notify(),
        },
    );
    window.focus(&name.focus_handle(cx), cx);
    cx.update_global::<Picker, _>(|picker, _| picker.input = Some(subscription));
}

#[cfg(all(test, windows))]
pub(crate) fn set_test_picker(cx: &mut App) -> impl FnOnce() -> bool + use<> {
    let open = OpenDialog {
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
    move || {
        matches!(observed.try_recv(), Ok(native::Command::PickerClosed(_, _)))
            && observed.is_empty()
    }
}

#[cfg(all(test, windows))]
pub(crate) fn observe_test_picker_window(window: gpui::WindowId, cx: &mut App) {
    cx.update_global::<Picker, _>(|picker, _| picker.window = Some(window));
    service::observe_picker_close(cx);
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
    use rust_i18n::Backend as _;
    let russian = crate::texts::Packed
        .translate("ru", "file_dialog.all_files")
        .unwrap();
    assert_eq!(russian, "Все файлы (*.*)");
    for title in [
        "All files (*.*)",
        "All Files",
        "Any file (*)",
        "All files(*.*)",
    ] {
        let kind = FileType::native(title.into(), 2);
        assert_eq!(kind.caption(&russian), russian);
        assert!(kind.suffixes.is_empty());
        assert_eq!(kind.native, Some(2));
    }
    let kind = FileType::native("Custom (*.png)".into(), 1);
    assert_eq!(kind.caption(&russian), "Custom (*.png)");
}
