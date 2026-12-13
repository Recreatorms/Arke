//! An interactive OpenSSH console for a saved SFTP location. OpenSSH owns authentication
//! and host verification. No password, passphrase or remote command is passed to the process.
use std::os::windows::process::CommandExt;
use std::process::Command;

use arke_core::remote::{RemoteUrl, Scheme};
use rust_i18n::t;
use windows::Win32::System::Threading::CREATE_NEW_CONSOLE;

use crate::settings::RemotePlace;

fn command(place: &RemotePlace) -> Result<Command, String> {
    let url = RemoteUrl::from_path(&place.url)
        .filter(|url| url.scheme == Scheme::Sftp)
        .ok_or_else(|| t!("net.bad_address").into_owned())?;
    let valid_name = |s: &str, extra: &str| {
        !s.starts_with('-') && s.chars().all(|c| c.is_alphanumeric() || extra.contains(c))
    };
    if !valid_name(&url.host, ".-_:%")
        || url
            .user
            .as_ref()
            .is_some_and(|user| !valid_name(user, r".-_@\ $"))
    {
        return Err(t!("net.bad_address").into_owned());
    }

    let directory = super::system_directory().map_err(|error| error.to_string())?;
    let mut command = Command::new(directory.join(r"OpenSSH\ssh.exe"));
    command.creation_flags(CREATE_NEW_CONSOLE.0);
    command.arg("-p").arg(url.port.to_string());
    if let Some(user) = url.user {
        command.arg("-l").arg(user);
    }
    if let Some(key) = &place.key_file {
        command.arg("-i").arg(key);
    }
    command.arg("--").arg(url.host);
    Ok(command)
}

pub(crate) fn open(place: &RemotePlace) -> Result<(), String> {
    command(place)?.spawn().map(|_| ()).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            t!("net.openssh_missing").into_owned()
        } else {
            error.to_string()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_uses_the_saved_identity_and_does_not_run_the_folder_as_a_command() {
        let place = RemotePlace {
            url: "sftp://alex@work@example.org:2222/home/alex;ignored".into(),
            key_file: Some(r"C:\My keys\id_ed25519".into()),
            ..Default::default()
        };
        let launch = command(&place).unwrap();
        assert_eq!(
            launch.get_args().collect::<Vec<_>>(),
            [
                "-p",
                "2222",
                "-l",
                "alex@work",
                "-i",
                r"C:\My keys\id_ed25519",
                "--",
                "example.org"
            ]
        );
        for invalid in [
            "sftp://-V",
            "sftp://user:password@server",
            "https://example.org",
        ] {
            assert!(
                command(&RemotePlace {
                    url: invalid.into(),
                    ..Default::default()
                })
                .is_err()
            );
        }
    }
}
