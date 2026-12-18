//! Network shares one shell enumeration across windows and tabs. Opening or expanding Network
//! starts discovery on demand. Saved locations never wait for the shell.
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use super::*;
use crate::components::Button;
use crate::place_names::{listed_among, place_label, share_label, shown_name};
use arke_core::remote::{RemoteUrl, Scheme};

#[derive(Clone, Default)]
pub(crate) struct Device {
    pub image: Option<Arc<gpui::RenderImage>>,
    pub name: String,
    pub category: String,
    pub path: Option<PathBuf>,
    #[cfg(windows)]
    pub native: Option<Arc<arke_platform::windows::net::NetworkDevice>>,
}

pub(crate) fn device(id: &str, cx: &App) -> Option<Device> {
    cx.try_global::<Shared>()?
        .0
        .read(cx)
        .devices
        .get(id)
        .cloned()
}

// A server is a shell item, not a filesystem folder. Resolve it without opening a connection.
pub(crate) fn for_path(path: &Path, cx: &mut App) -> Option<Device> {
    let host = arke_core::net::share_server(path);
    if host.is_none() && !arke_core::remote::is_remote(path) {
        return None;
    }
    let store = SettingsStore::global(cx);
    let settings = &store.read(cx).settings;
    let alias = shown_name(&settings.place_names, path);
    let (name, category) = if let Some(host) = host {
        if let Some(found) = cx.try_global::<Shared>().and_then(|shared| {
            shared.0.read(cx).devices.values().find(|d| {
                d.path
                    .as_deref()
                    .is_some_and(|p| arke_core::path::same(p, path))
            })
        }) {
            let mut item = found.clone();
            if let Some(alias) = alias {
                item.name = alias;
            }
            return Some(item);
        }
        (host.to_owned(), t!("net.computers").into_owned())
    } else {
        let url = RemoteUrl::from_path(path)?;
        if !settings.remote_places.iter().any(|r| r.url == path) {
            return None;
        }
        let kind = match url.scheme {
            Scheme::Sftp => "SSH / SFTP", Scheme::Ftp => "FTP",
            Scheme::Dav => "WebDAV",
            Scheme::Davs => "WebDAV (HTTPS)",
            Scheme::Mtp => return None,
        };
        (url.host_port(), kind.to_owned())
    };
    Some(Device {
        name: alias.unwrap_or(name),
        category,
        path: Some(path.to_owned()),
        ..Device::default()
    })
}

#[derive(Default)]
struct Directory {
    devices: BTreeMap<String, Device>,
    updated: Option<Instant>,
    loading: bool,
    error: Option<String>,
}

struct Shared(Entity<Directory>);
impl gpui::Global for Shared {}

pub(crate) fn observe_network<T: 'static>(cx: &mut Context<T>) -> gpui::Subscription {
    if !cx.has_global::<Shared>() {
        let directory = cx.new(|_| Directory::default());
        cx.set_global(Shared(directory));
    }
    let directory = cx.global::<Shared>().0.clone();
    cx.observe(&directory, |_, _, cx| cx.notify())
}

// The sidebar follows the page's results without querying the network at application startup.
pub(crate) fn network_computers(cx: &App) -> Vec<(PathBuf, String)> {
    let dir = cx.global::<Shared>().0.read(cx);
    let mut computers: Vec<_> = dir
        .devices
        .values()
        .filter_map(|device| Some((device.path.clone()?, device.name.clone())))
        .collect();
    computers.sort_by_cached_key(|(_, label)| label.to_lowercase());
    computers
}

#[cfg(all(test, windows))]
pub(crate) fn devices_for_test(cx: &App) -> Vec<Device> {
    cx.global::<Shared>()
        .0
        .read(cx)
        .devices
        .values()
        .cloned()
        .collect()
}

#[cfg(test)]
pub(crate) fn add_computer_for_test(name: &str, path: &str, cx: &mut App) {
    cx.global::<Shared>().0.clone().update(cx, |dir, cx| {
        dir.devices.insert(
            if path.is_empty() {
                name.into()
            } else {
                path.into()
            },
            Device {
                image: None,
                name: name.into(),
                category: String::new(),
                path: (!path.is_empty()).then(|| path.into()),
                ..Device::default()
            },
        );
        cx.notify();
    });
}

pub(super) fn watch(cx: &mut Context<HomePage>) -> gpui::Subscription {
    let subscription = observe_network(cx);
    discover_if_stale(cx);
    subscription
}

pub(crate) fn discover_if_stale(cx: &mut App) {
    let directory = &cx.global::<Shared>().0;
    if directory
        .read(cx)
        .updated
        .is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
    {
        refresh_network(cx);
    }
}

// Ordinary GPUI tests use fixtures. Only the opt-in Windows integration test asks the shell.
#[cfg(all(test, windows))]
pub(crate) struct LiveDiscovery;
#[cfg(all(test, windows))]
impl gpui::Global for LiveDiscovery {}

pub(crate) fn refresh_network(cx: &mut App) {
    #[cfg(all(test, windows))]
    if !cx.has_global::<LiveDiscovery>() {
        return;
    }
    #[cfg(windows)]
    if let Some(shared) = cx.try_global::<Shared>() {
        let directory = shared.0.clone();
        if directory.read(cx).loading {
            return;
        }
        directory.update(cx, |dir, cx| {
            dir.error = None;
            dir.loading = true;
            cx.notify();
            let (tx, rx) = flume::unbounded();
            spawn_thread("network-discovery", move || {
                let result = arke_platform::windows::net::discover_devices(|device| {
                    tx.send(Ok(Some(device))).is_ok()
                });
                let _ = tx.send(result.map(|_| None).map_err(|e| e.to_string()));
            });
            cx.spawn(async move |this, cx| {
                let mut seen = std::collections::HashSet::new();
                let error = loop {
                    let mut device = match rx.recv_async().await {
                        Ok(Ok(Some(device))) => device,
                        Ok(Ok(None)) => break None,
                        Ok(Err(message)) => break Some(message),
                        Err(error) => break Some(error.to_string()),
                    };
                    let id = device.id().to_owned();
                    seen.insert(id.clone());
                    let row = Device {
                        image: device.icon.take().and_then(crate::media::to_render_image),
                        name: device.name.clone(),
                        category: device.category.clone(),
                        path: device.path.clone(),
                        native: Some(Arc::new(device)),
                    };
                    if this
                        .update(cx, |dir, cx| {
                            if let Some(old) = dir.devices.insert(id, row)
                                && let Some(image) = old.image
                            {
                                crate::media::drop_image_later(image, cx);
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                };
                let _ = this.update(cx, |dir, cx| {
                    if error.is_none() {
                        dir.devices.retain(|id, row| {
                            if seen.contains(id) {
                                return true;
                            }
                            if let Some(image) = row.image.take() {
                                crate::media::drop_image_later(image, cx);
                            }
                            false
                        });
                    }
                    dir.error = error;
                    dir.loading = false;
                    dir.updated = Some(Instant::now());
                    cx.notify();
                });
            })
            .detach();
        });
    }
    #[cfg(not(windows))]
    let _ = cx;
}

struct Card {
    image: Option<Arc<gpui::RenderImage>>,
    id: usize,
    icon: Icon,
    name: String,
    detail: Option<String>,
    open: HomeEvent,
}

fn stable_id(key: impl Hash) -> usize {
    let mut hash = DefaultHasher::new();
    key.hash(&mut hash);
    hash.finish() as usize
}

impl Card {
    fn folder(path: &Path, icon: Icon, name: String, detail: Option<String>) -> Self {
        Self {
            image: None,
            id: stable_id(path),
            icon,
            name,
            detail,
            open: HomeEvent::OpenFolder(path.to_path_buf()),
        }
    }
}

impl HomePage {
    pub(super) fn pick_network_folder(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.pick(&Spot::Card(card_key(("network-item", stable_id(root)))));
        self.reveal.set(true);
        cx.notify();
    }

    fn network_card(&self, item: Card, section: Section, cx: &mut Context<Self>) -> AnyElement {
        let id = ("network-item", item.id);
        let (label, menu) = match &item.open {
            HomeEvent::OpenFolder(path) => (
                self.card_name(path, item.name),
                Some(SpotMenu::Place(path.clone())),
            ),
            HomeEvent::Device(id) => (CardName::Text(item.name), Some(SpotMenu::Device(id.clone()))),
            _ => (CardName::Text(item.name), None),
        };
        let card = self.place_card(
            id,
            item.image,
            item.icon,
            label,
            item.detail,
            None,
            item.open.clone(),
            cx,
        );
        self.key_spot(
            card,
            || {
                KeySpot::new(
                    Spot::Card(card_key(id)),
                    section,
                    Open::Event(item.open),
                    menu,
                )
            },
            cx,
        )
        .into_any_element()
    }

    pub(super) fn render_network(&self, cx: &mut Context<Self>) -> Div {
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(theme::s_8())
            .pt(theme::s_12())
            .child(
                Button::new("network-add", t!("sidebar.add_location").into_owned())
                    .icon(Icon::Plus)
                    .key_stop()
                    .selector("network-add")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::AddNetworkLocation))),
            )
            .child(
                Button::new("network-add-ssh", t!("net.add_ssh").into_owned())
                    .icon(Icon::Terminal)
                    .key_stop()
                    .selector("network-add-ssh")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::AddSsh))),
            )
            .child(
                Button::new(
                    "network-settings",
                    t!("net.discovery_settings").into_owned(),
                )
                .icon(Icon::Settings)
                .key_stop()
                .on_click(|_, _, cx| {
                    crate::workspace::update_page::open_url(
                        "ms-settings:network-advancedsharing",
                        cx,
                    )
                }),
            );
        let mut body = div().w_full().flex().flex_col().child(actions);
        let directory = cx.global::<Shared>().0.read(cx);
        let mut computers = Vec::new();
        let mut devices = BTreeMap::<String, Vec<Card>>::new();
        for (id, device) in &directory.devices {
            if let Some(path) = &device.path {
                if !listed_among(&self.places, path) {
                    let mut computer =
                        Card::folder(path, Icon::KfDesktop, device.name.clone(), None);
                    computer.image = device.image.clone();
                    computers.push(computer);
                }
            } else {
                let category = if device.category.is_empty() {
                    t!("net.other_devices").into_owned()
                } else {
                    device.category.clone()
                };
                devices.entry(category).or_default().push(Card {
                    image: device.image.clone(),
                    id: stable_id(id),
                    icon: Icon::Globe,
                    name: device.name.clone(),
                    detail: None,
                    open: HomeEvent::Device(id.clone()),
                });
            }
        }
        let status = if directory.loading {
            Some(t!("net.discovering").into_owned())
        } else if let Some(error) = &directory.error {
            Some(format!("{} — {error}", t!("net.discovery_failed")))
        } else if directory.devices.is_empty() {
            Some(t!("net.empty").into_owned())
        } else {
            None
        };
        if let Some(status) = status {
            let selector = if directory.loading {
                "network-discovering"
            } else if directory.error.is_some() {
                "network-error"
            } else {
                "network-empty"
            };
            body = body.child(
                div()
                    .debug_selector(move || selector.to_owned())
                    .pt(theme::s_12())
                    .text_color(theme::text_muted())
                    .child(status),
            );
        }

        let mut ssh = Vec::new();
        let mut dav = Vec::new();
        let mut ftp = Vec::new();
        for saved in &SettingsStore::global(cx).read(cx).settings.remote_places {
            let Some(url) = RemoteUrl::from_path(&saved.url) else {
                continue;
            };
            let (group, icon) = match url.scheme {
                Scheme::Ftp => (&mut ftp, Icon::Globe),
                Scheme::Sftp => (&mut ssh, Icon::Terminal),
                Scheme::Dav | Scheme::Davs => (&mut dav, Icon::Globe),
                Scheme::Mtp => continue,
            };
            let label = shown_name(&self.names, &saved.url).unwrap_or_else(|| url.host_port());
            group.push(Card::folder(
                &saved.url,
                icon,
                label,
                Some(saved.url.display().to_string()),
            ));
        }
        let drives = self
            .places
            .iter()
            .filter(|place| matches!(place.kind, PlaceKind::Drive { remote: true, .. }))
            .map(|place| {
                Card::folder(
                    &place.path,
                    Icon::NetDrive,
                    place_label(&self.names, place),
                    None,
                )
            })
            .collect();
        let shares = self
            .shares
            .iter()
            .filter(|path| !listed_among(&self.places, path))
            .map(|path| {
                let label = shown_name(&self.names, path).unwrap_or_else(|| share_label(path));
                Card::folder(
                    path,
                    Icon::NetDrive,
                    label,
                    Some(path.display().to_string()),
                )
            })
            .collect();
        let groups = [(t!("net.computers").into_owned(), computers)]
            .into_iter()
            .chain(devices)
            .chain([
                (t!("net.network_drives").into_owned(), drives),
                (t!("net.shares").into_owned(), shares),
                ("SSH".to_string(), ssh),
                ("WebDAV".to_string(), dav),
                ("FTP".to_string(), ftp),
            ]);
        for (index, (heading, mut cards)) in groups.enumerate() {
            if cards.is_empty() {
                continue;
            }
            cards.sort_by_cached_key(|c| c.name.to_lowercase());
            let title = format!("{heading} ({})", cards.len());
            let items = cards
                .into_iter()
                .map(|card| self.network_card(card, Section::Network(index), cx));
            body = body
                .child(Self::page_heading(title))
                .child(div().flex().flex_wrap().gap(theme::s_12()).children(items));
        }
        body
    }
}
