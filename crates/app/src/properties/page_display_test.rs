use super::PropertyPage;
use crate::properties::page_content::{Interaction, Row};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::HWND, UI::WindowsAndMessaging::FindWindowExW},
    core::w,
};

macro_rules! ensure {
    ($condition:expr $(,$msg:literal)?) => {
        if !$condition {return Err(std::io::Error::other([stringify!($condition) $(, $msg)?].join(" ")).into());}
    }
}
#[test]
#[ignore = "uses the built arke.exe and Windows shell handlers"]
fn arke_draws_property_actions_and_closing_hardware_keeps_the_workspace_alive() {
    use PropertyPage::*;
    let original_language = rust_i18n::locale().to_string();
    rust_i18n::set_locale("ru");
    let binary =
        std::env::var_os("ARKE_PROPERTIES_TEST_BINARY").expect("path to the built arke.exe");
    assert!(std::path::Path::new(&binary).is_file());
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().to_owned();
    let drive = std::path::PathBuf::from(std::env::var("SystemDrive").unwrap() + r"\");
    let file=folder.join("properties-test.txt");
    std::fs::write(&file,b"Arke").unwrap();
    let (tx, rx) = flume::unbounded();
    gpui_platform::application().with_assets(crate::assets::Assets).run(move|cx|{
        let services=crate::explorer::Services{fs:Arc::new(arke_core::fs::RealFs),shell:Arc::new(crate::platform::windows::WinShell),remotes:crate::remote_shell::test_remotes()};
        let main=crate::app_windows::open_explorer_window(cx,&services,None,None,Instant::now(),None).unwrap();
        cx.spawn(async move|cx|{
            let run:gpui::Result<()>=async {
                for (path,pages) in [
                    (file,&[Details,Security,Versions][..]),
                    (folder,&[Sharing,Security,Versions,Customize][..]),
                    (drive,&[Tools,Hardware,Sharing,Security,Versions,Quota,Hardware][..]),
                ]{
                    let handle=cx.update(|cx|crate::properties::open(services.clone(),vec![(path.clone(),path.is_dir())],cx)).unwrap();
                    let view=handle.root(cx)?;
                    for &page in pages{
                        view.update(cx,|v,cx|v.select_page(page,cx));
                        let deadline=Instant::now()+Duration::from_secs(12);
                        loop{
                            cx.background_executor().timer(Duration::from_millis(40)).await;
                            if matches!(page,Sharing|Security) && view.update(cx,|v,_|v.access_editor.as_ref().is_some_and(|e|e.ready_for_test())) {break;}
                            let ready=view.update(cx,|v,_|v.page_data.get(&page).cloned());
                            if let Some(data)=ready{
                                ensure!(page==Details && data.iter().flat_map(|s|&s.rows).any(|r|matches!(r,Row::Field(..))) || data.iter().flat_map(|s|&s.rows).any(|r|matches!(r,Row::Actions(actions) if !actions.is_empty())), "{page:?} actions");
                                if page==Tools {
                                    ensure!(data[0].title=="Проверка диска","Russian Tools heading");
                                }
                                if page==Customize {
                                    ensure!(data[0].title=="Оптимизация папки");
                                    ensure!(data.iter().flat_map(|s|&s.rows).any(|r|matches!(r,Row::Actions(actions) if actions.iter().any(|a| a.id==14183 && a.enabled))), "folder icon action missing");
                                    handle.update(cx,|v,w,cx|v.open_icons(w,cx))?;
                                    loop {
                                        cx.background_executor().timer(Duration::from_millis(30)).await;
                                        if view.update(cx,|v,_|v.gallery.as_ref().is_some_and(|g|g.preview_available())) {break;}
                                        ensure!(Instant::now()<deadline,"no icon previews");
                                    }
                                    handle.update(cx,|v,w,cx|v.close(&crate::properties::CloseProperties,w,cx))?;
                                    ensure!(view.update(cx,|v,_|v.gallery.is_none()));
                                    let picture=path.join("Выбор.png");
                                    std::fs::write(&picture,[])?;
                                    handle.update(cx,|v,w,cx|v.browse_custom_file(false,w,cx))?;
                                    let picker=cx.update(|cx|cx.windows().into_iter().find(|w|crate::file_dialogs::is_picker_window(w.window_id(),cx))).expect("Arke file picker");
                                    let owner=handle.update(cx,|_,w,_|crate::shell::window_ref(w).unwrap().raw())?;
                                    picker.update(cx,|_,w,cx|->gpui::Result<()>{
                                        let child=HWND(crate::shell::window_ref(w).unwrap().raw() as *mut _);
                                        ensure!(unsafe{windows::Win32::UI::WindowsAndMessaging::GetWindow(child,windows::Win32::UI::WindowsAndMessaging::GW_OWNER)}?.0 as isize==owner);
                                        ensure!(crate::file_dialogs::submit(picker.window_id(),cx,std::slice::from_ref(&picture)));
                                        Ok(())
                                    })??;
                                    loop {
                                        cx.background_executor().timer(Duration::from_millis(40)).await;
                                        if path.join("desktop.ini").exists() && cx.update(|cx|cx.windows().len())==2 {break;}
                                        ensure!(Instant::now()<deadline,"picture was not applied");
                                    }
                                    let choices=data.iter().flat_map(|s|&s.rows).find_map(|r|if let Row::Choices{id,labels,selected}=r{Some((*id,labels,*selected))}else{None}).unwrap();
                                    let index=usize::from(choices.2==Some(0));
                                    let label=choices.1[index].clone();
                                    view.update(cx,|v,_|v.sheet.as_ref().unwrap().act(page,Interaction::Select{id:choices.0,index,label}));
                                    while !view.update(cx,|v,_|v.sheet_dirty){
                                        ensure!(Instant::now()<deadline,"folder template change");
                                        cx.background_executor().timer(Duration::from_millis(30)).await;
                                    }
                                    view.update(cx,|v,_|v.apply_sheet());
                                    while view.update(cx,|v,_|v.sheet_dirty){
                                        ensure!(Instant::now()<deadline,"apply folder template");
                                        cx.background_executor().timer(Duration::from_millis(30)).await;
                                    }
                                }
                                break;
                            }
                            ensure!(Instant::now()<deadline,"{page:?} never loaded");
                        }
                        cx.background_executor().timer(Duration::from_millis(80)).await;
                        handle.update(cx,|_,window,_|->gpui::Result<()>{
                            let root=HWND(crate::shell::window_ref(window).unwrap().raw() as *mut _);
                            ensure!(unsafe{FindWindowExW(Some(root),None,w!("STATIC"),None)}.is_err(),"native sheet in Arke window");
                            let image=window.render_to_image()?;
                            ensure!(image.width()>400 && image.height()>260);
                            if let Some(dir)=std::env::var_os("ARKE_PROPERTIES_TEST_IMAGES"){
                                image.save(std::path::Path::new(&dir).join(format!("{page:?}.png")))?;
                            }
                            Ok(())
                        })??;
                    }
                    handle.update(cx,|v,window,_|v.close_window(window))?;
                    drop(view);
                    cx.background_executor().timer(Duration::from_millis(350)).await;
                    ensure!(main.update(cx,|_,window,_|window.bounds().size.width>gpui::px(0.))?);
                    ensure!(cx.update(|cx|cx.windows().len())==1);
                }
                Ok(())
            }.await;
            let _=tx.send(run);
            cx.update(|cx|cx.quit());
        }).detach();
    });
    rust_i18n::set_locale(&original_language);
    rx.try_recv()
        .expect("Closing Properties terminated the application")
        .unwrap();
}
