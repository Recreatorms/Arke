//! Exercises the actual cross-process result path without switching the user's desktop.

use super::*;
use std::path::Path;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoTaskMemFree};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEWINDOW, DESKTOP_ENUMERATE,
    DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, EnumDesktopWindows, GetThreadDesktop, HDESK,
    SetThreadDesktop,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, GetCurrentThreadId, PROCESS_INFORMATION, STARTUPINFOW,
    TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS,
    FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{GUID, PCWSTR, PWSTR};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances the successful call on the same thread.
        unsafe { CoUninitialize() };
    }
}

struct Desktop(HDESK);

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: this test owns the desktop handle and never switches to it.
        let _ = unsafe { CloseDesktop(self.0) };
    }
}

struct Child(HANDLE);

struct TestThread(HDESK);

impl Drop for TestThread {
    fn drop(&mut self) {
        // SAFETY: restores this test thread's desktop association, never the active desktop.
        let _ = unsafe { SetThreadDesktop(self.0) };
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // SAFETY: the handle identifies only the fixture process created by this test.
        unsafe {
            if WaitForSingleObject(self.0, 0) != WAIT_OBJECT_0 {
                let _ = TerminateProcess(self.0, 1);
                let _ = WaitForSingleObject(self.0, 2000);
            }
            let _ = CloseHandle(self.0);
        }
    }
}

fn fixture(folder: &Path) {
    let scenario = std::fs::read_to_string(folder.join("arke-file-dialog-fixture")).unwrap();
    // SAFETY: this is the fixture's dedicated UI thread and its owned COM objects.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let _apartment = Apartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).unwrap();
        let mut options = FOS_DONTADDTORECENT | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
        if scenario.starts_with("folder") {
            options |= FOS_PICKFOLDERS;
        } else {
            options |= FOS_FILEMUSTEXIST;
        }
        dialog.SetOptions(options).unwrap();
        dialog
            .SetClientGuid(&GUID::from_u128(0xa6ebda57_c42f_4c65_b853_995c35447f04))
            .unwrap();
        if !scenario.starts_with("folder") {
            dialog
                .SetFileTypes(&[
                    COMDLG_FILTERSPEC {
                        pszName: w!("Image files"),
                        pszSpec: w!("*.png;*.jpg"),
                    },
                    COMDLG_FILTERSPEC {
                        pszName: w!("Text files"),
                        pszSpec: w!("*.txt"),
                    },
                ])
                .unwrap();
            dialog.SetFileTypeIndex(2).unwrap();
        }
        let wide = arke_core::wide(folder.as_os_str());
        let folder_item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).unwrap();
        dialog.SetFolder(&folder_item).unwrap();
        let owner = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Arke calling window test"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            64,
            64,
            400,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let result = dialog.Show(Some(owner));
        DestroyWindow(owner).unwrap();
        if scenario.ends_with("cancel") {
            let error = result.unwrap_err();
            assert_eq!(
                error.code(),
                windows::Win32::Foundation::ERROR_CANCELLED.to_hresult()
            );
            std::fs::write(folder.join("cancelled"), "").unwrap();
            return;
        }
        result.unwrap();
        let selected = dialog.GetResult().unwrap();
        let name = selected.GetDisplayName(SIGDN_FILESYSPATH).unwrap();
        let path = name.to_string().unwrap();
        CoTaskMemFree(Some(name.0.cast()));
        std::fs::write(folder.join("chosen-path"), path).unwrap();
    }
}

fn launch_fixture(folder: &Path, desktop_name: &mut [u16]) -> (Child, u32) {
    let exe = std::env::current_exe().unwrap();
    let args = format!(
        "\"{}\" --ignored --test-threads=1 --exact file_dialogs::native::windows_test::file_dialog_returns_exact_path_to_external_app",
        exe.display(),
    );
    let exe = arke_core::wide(exe.as_os_str());
    let folder = arke_core::wide(folder.as_os_str());
    let mut args = arke_core::wide(args);
    let mut start = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop_name.as_mut_ptr()),
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: the buffers and start information live through process creation. The child
    // starts in the test desktop and scratch directory and inherits no handles.
    unsafe {
        CreateProcessW(
            PCWSTR(exe.as_ptr()),
            Some(PWSTR(args.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR(folder.as_ptr()),
            &raw mut start,
            &raw mut info,
        )
        .unwrap();
        CloseHandle(info.hThread).unwrap();
    }
    (Child(info.hProcess), info.dwProcessId)
}

fn visible_fixture(desktop: &Desktop, process: u32) -> Option<Dialog> {
    struct Search {
        process: u32,
        dialog: Option<Dialog>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> windows_core::BOOL {
        // SAFETY: the caller passes a live stack object to the synchronous enumeration.
        let search = unsafe { &mut *(data.0 as *mut Search) };
        if let Some(dialog) = Dialog::identify(hwnd)
            && dialog.process == search.process
            && dialog.visible()
        {
            search.dialog = Some(dialog);
            return false.into();
        }
        true.into()
    }
    let mut search = Search {
        process,
        dialog: None,
    };
    // SAFETY: desktop belongs to the test and the callback only queries its windows.
    let _ = unsafe {
        EnumDesktopWindows(
            Some(desktop.0),
            Some(visit),
            LPARAM(&raw mut search as isize),
        )
    };
    search.dialog
}

fn wait_for_fixture(
    desktop: &Desktop,
    process: u32,
    mode: Mode,
    automation: Option<&IUIAutomation>,
) -> Dialog {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(dialog) = visible_fixture(desktop, process) {
            let controls = Controls::read(dialog.hwnd());
            if controls.mode(dialog.hwnd(), automation) == Some(mode) {
                return dialog;
            }
            assert!(
                Instant::now() < deadline,
                "unexpected {mode:?} dialog controls, button {:?}, edit {:?}, types {:?}",
                text(controls.button, 128),
                text(controls.edit, 128),
                send(controls.types, CB_GETCOUNT, 0, 0)
            );
        }
        assert!(
            Instant::now() < deadline,
            "Windows Open dialog did not become ready"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn check_picker_show_on_private_desktop() {
    let mut before = RECT::default();
    let mut after = RECT::default();
    // SAFETY: this test creates and destroys its own window on the inactive desktop.
    unsafe {
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Arke prepared window test"),
            WS_OVERLAPPEDWINDOW,
            32,
            32,
            480,
            320,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let initially_hidden = !IsWindowVisible(window).as_bool();
        GetWindowRect(window, &mut before).unwrap();
        crate::platform::windows::show_prepared_window(window);
        let visible = IsWindowVisible(window).as_bool();
        GetWindowRect(window, &mut after).unwrap();
        let unrelated = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Arke unrelated window test"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            64,
            64,
            400,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let dialog = Dialog {
            owner: window.0 as isize,
            process: std::process::id(),
            ..Dialog::test_dialog()
        };
        let captured = dialog.caller(unrelated).map(|caller| caller.hwnd);
        DestroyWindow(unrelated).unwrap();
        DestroyWindow(window).unwrap();
        assert!(initially_hidden && visible);
        assert_eq!(before, after);
        assert_eq!(captured, Some(window.0 as isize));
        assert!(Caller::read(window).is_none());
    }
}

#[test]
#[ignore = "opens a genuine Windows file dialog on a private, inactive desktop"]
fn file_dialog_returns_exact_path_to_external_app() {
    let current = std::env::current_dir().unwrap();
    if current.join("arke-file-dialog-fixture").is_file() {
        fixture(&current);
        return;
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let scratch = tempfile::tempdir_in(workspace.join("target")).unwrap();
    let name = "Проверка вложения.txt";
    let file = scratch.path().join(name);
    std::fs::write(&file, "Test file contents").unwrap();
    std::fs::write(scratch.path().join("arke-file-dialog-fixture"), "").unwrap();

    let mut desktop_name = arke_core::wide(format!("ArkeFileDialogTest-{}", std::process::id()));
    let access = DESKTOP_CREATEWINDOW.0
        | DESKTOP_ENUMERATE.0
        | DESKTOP_READOBJECTS.0
        | DESKTOP_WRITEOBJECTS.0;
    // SAFETY: creates a new, inactive desktop. No call switches the input desktop.
    let desktop = Desktop(
        unsafe {
            CreateDesktopW(
                PCWSTR(desktop_name.as_ptr()),
                PCWSTR::null(),
                None,
                DESKTOP_CONTROL_FLAGS(0),
                access,
                None,
            )
        }
        .unwrap(),
    );
    let (child, pid) = launch_fixture(scratch.path(), &mut desktop_name);
    // SAFETY: only changes where this test thread can send messages. The private desktop is
    // never made active, and the previous desktop is restored once the COM objects are gone.
    let _test_thread = unsafe {
        let previous = GetThreadDesktop(GetCurrentThreadId()).unwrap();
        SetThreadDesktop(desktop.0).unwrap();
        TestThread(previous)
    };
    check_picker_show_on_private_desktop();
    // SAFETY: COM is initialized and balanced on this test thread.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }.unwrap();
    let _apartment = Apartment;
    let automation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
    let dialog = wait_for_fixture(&desktop, pid, Mode::File, automation.as_ref());
    let (types, selected) = Controls::read(dialog.hwnd()).types();
    assert_eq!(types[0].caption("ru"), "Изображения");
    assert_eq!(selected, 1);
    assert_eq!(types[selected].caption("ru"), "Текстовые файлы");
    let caller = dialog
        .caller(HWND::default())
        .expect("the owner of the file dialog");
    assert_eq!(caller.hwnd, dialog.owner);
    assert_eq!(caller.process, pid);
    let hidden = Occluded::new(dialog).expect("masking the external dialog");
    drop(hidden);
    assert!(
        dialog.alive() && dialog.visible(),
        "the original request must remain open after restoring it"
    );
    let _hidden = Occluded::new(dialog).expect("masking the external dialog again");
    submit(dialog, Mode::File, &file, None, automation.as_ref()).unwrap();
    assert!(
        wait_for_close(dialog),
        "native dialog did not accept the file"
    );
    // SAFETY: waits on the fixture process handle this test owns.
    assert_eq!(unsafe { WaitForSingleObject(child.0, 3000) }, WAIT_OBJECT_0);
    let selected = std::fs::read_to_string(scratch.path().join("chosen-path")).unwrap();
    assert_eq!(Path::new(&selected), file);
    assert_eq!(
        std::fs::read_to_string(&selected).unwrap(),
        "Test file contents"
    );
    let folder = scratch.path().join("Папка с пробелами");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(scratch.path().join("arke-file-dialog-fixture"), "folder").unwrap();
    for path in [&folder, &scratch.path().to_path_buf()] {
        let (child, pid) = launch_fixture(scratch.path(), &mut desktop_name);
        let dialog = wait_for_fixture(&desktop, pid, Mode::Folder, automation.as_ref());
        let _hidden = Occluded::new(dialog).expect("masking the folder dialog");
        assert!(submit(dialog, Mode::Folder, &file, None, automation.as_ref()).is_err());
        submit(dialog, Mode::Folder, path, None, automation.as_ref()).unwrap();
        if !wait_for_close(dialog) {
            let controls = Controls::read(dialog.hwnd());
            panic!(
                "native dialog did not accept {path:?}, current folder: {:?}, address: {:?}, edit: {:?}, button: {:?}",
                start_folder(dialog.hwnd(), &controls, automation.as_ref()),
                text(controls.address, 4096),
                text(controls.edit, 4096),
                text(controls.button, 128),
            );
        }
        // SAFETY: this is the fixture's owned process handle.
        assert_eq!(unsafe { WaitForSingleObject(child.0, 3000) }, WAIT_OBJECT_0);
        let selected = std::fs::read_to_string(scratch.path().join("chosen-path")).unwrap();
        assert_eq!(Path::new(&selected), path);
    }
    for (scenario, mode) in [("cancel", Mode::File), ("folder-cancel", Mode::Folder)] {
        let cancelled = scratch.path().join("cancelled");
        std::fs::write(scratch.path().join("arke-file-dialog-fixture"), scenario).unwrap();
        let (child, pid) = launch_fixture(scratch.path(), &mut desktop_name);
        let dialog = wait_for_fixture(&desktop, pid, mode, automation.as_ref());
        let hidden = Occluded::new(dialog).expect("masking the dialog before cancellation");
        let mut takeover = Some(Takeover::new(hidden, mode));
        let (events, _) = flume::unbounded();
        handle(
            Command::PickerClosed(dialog, None),
            automation.as_ref(),
            &mut takeover,
            &events,
        );
        assert!(
            takeover.is_none(),
            "cancellation must end the masked request"
        );
        // SAFETY: this is the fixture's owned process handle.
        assert_eq!(unsafe { WaitForSingleObject(child.0, 3000) }, WAIT_OBJECT_0);
        assert!(
            cancelled.is_file(),
            "the calling Windows app did not receive cancellation"
        );
        std::fs::remove_file(cancelled).unwrap();
    }
}
