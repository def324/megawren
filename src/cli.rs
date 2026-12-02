//! Shell operands are validated before starting the SDK. The transfer worker
//! reopens them with its normal filesystem boundaries at the point of use.
use crate::{Command, input, prompt, state, transfer::Boundary};
use anyhow::{Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use zeroize::Zeroizing;

pub enum Transfer {
    Get {
        sources: Vec<Zeroizing<String>>,
        destination: PathBuf,
        overwrite: bool,
    },
    Put {
        sources: Vec<PathBuf>,
        destination: String,
    },
}

pub fn remote_path(path: &str) -> Result<()> {
    ensure!(path.starts_with('/'), "Remote paths must begin with /");
    path.split('/')
        .filter(|p| !p.is_empty())
        .try_for_each(state::component)
}

fn is_root(path: &str) -> bool {
    path.trim_matches('/').is_empty()
}

fn validate_public_link(link: &str) -> Result<()> {
    let (target, key_length): (&str, usize) =
        if let Some(rest) = link.strip_prefix("https://mega.nz/folder/") {
            (rest, 22)
        } else if let Some(rest) = link.strip_prefix("https://mega.nz/file/") {
            (rest, 43)
        } else {
            anyhow::bail!("Invalid MEGA link");
        };
    let (location, key) = target
        .split_once(['#', '!'])
        .ok_or_else(|| anyhow::anyhow!("Missing MEGA link key"))?;
    let handle = location.split('?').next().unwrap_or_default();
    ensure!(
        !handle.contains('/') && !key.contains(['/', '!', '?', '#']),
        "Links to items inside a shared folder are unsupported. Use a direct public link to the intended file or folder."
    );
    let base64url = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    };
    let raw = key.trim_end_matches('=');
    ensure!(
        !link.contains(['\r', '\n', '\0'])
            && handle.len() == 8
            && base64url(handle)
            && raw.len() == key_length
            && base64url(raw)
            && (key.len() == key_length || key.len() == key_length.next_multiple_of(4)),
        "Invalid MEGA link"
    );
    Ok(())
}

fn destination(paths: &mut Vec<PathBuf>, default: &str) -> PathBuf {
    if paths.len() > 1 {
        paths.pop().unwrap()
    } else {
        PathBuf::from(default)
    }
}

impl Transfer {
    pub fn prepare(
        command: Option<&mut Command>,
        root: &Path,
        cancel: &AtomicBool,
    ) -> Result<Option<Self>> {
        match command {
            Some(Command::Get { paths, overwrite }) => {
                let mut paths = std::mem::take(paths);
                let mut to = destination(&mut paths, ".");
                let sources = if paths.is_empty() {
                    ensure!(
                        input::can_prompt(),
                        "Supply a remote path or MEGA link to download."
                    );
                    let source = prompt("Remote path or MEGA link: ", cancel)?;
                    let folder = crate::line("Download into folder [.]: ", cancel)?;
                    if !folder.is_empty() {
                        to = PathBuf::from(folder);
                    }
                    vec![source]
                } else {
                    paths
                        .into_iter()
                        .map(|p| {
                            p.into_os_string()
                                .into_string()
                                .map(Zeroizing::new)
                                .map_err(|_| anyhow::anyhow!("Remote paths must be UTF-8"))
                        })
                        .collect::<Result<Vec<_>>>()?
                };
                for source in &sources {
                    if source.starts_with("https://mega.nz/") {
                        ensure!(
                            sources.len() == 1,
                            "Download a public link in its own command."
                        );
                        validate_public_link(source)?;
                    } else {
                        remote_path(source)?;
                    }
                }
                ensure!(
                    !to.as_os_str()
                        .as_encoded_bytes()
                        .starts_with(b"https://mega.nz/"),
                    "The last argument must be a local directory. Download each public link in its own command."
                );
                Boundary::new(Some(root))?.directory(&to)?;
                Ok(Some(Self::Get {
                    sources,
                    destination: to,
                    overwrite: *overwrite,
                }))
            }
            Some(Command::Put { paths }) => {
                let mut sources = std::mem::take(paths);
                let to = destination(&mut sources, "/")
                    .into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("Remote paths must be UTF-8"))?;
                remote_path(&to)?;
                let boundary = Boundary::new(Some(root))?;
                let mut names = HashSet::new();
                for path in &sources {
                    input::check(cancel)?;
                    let source = boundary
                        .source(path)
                        .map_err(|e| anyhow::anyhow!("Cannot upload {}: {e}", path.display()))?;
                    ensure!(
                        names.insert(source.name),
                        "Upload sources have the same destination name"
                    );
                }
                Ok(Some(Self::Put {
                    sources,
                    destination: to,
                }))
            }
            Some(Command::Ls { remote, .. }) => {
                remote_path(remote)?;
                Ok(None)
            }
            Some(Command::Mkdir { paths, .. }) => {
                paths.iter().try_for_each(|p| remote_path(p))?;
                Ok(None)
            }
            Some(Command::Mv { paths } | Command::Cp { paths }) => {
                paths.iter().try_for_each(|p| remote_path(p))?;
                ensure!(
                    !paths[..paths.len() - 1].iter().any(|p| is_root(p)),
                    "Choose files or folders below /"
                );
                Ok(None)
            }
            Some(Command::Rm { paths, .. }) => {
                paths.iter().try_for_each(|p| remote_path(p))?;
                ensure!(
                    !paths.iter().any(|p| is_root(p)),
                    "The cloud drive itself cannot be moved to the Rubbish Bin"
                );
                Ok(None)
            }
            _ => Ok(None),
        }
    }
    pub fn public_link(&self) -> Option<&str> {
        match self {
            Self::Get { sources, .. } if sources[0].starts_with("https://mega.nz/") => {
                Some(&sources[0])
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod public_link_tests {
    use super::validate_public_link;

    #[test]
    fn direct_links_accept_tracking_queries_and_padded_or_unpadded_keys() {
        for link in [
            "https://mega.nz/folder/abcdefgh#abcdefghijklmnopqrstuv",
            "https://mega.nz/folder/abcdefgh?utm_source=x#abcdefghijklmnopqrstuv==",
            "https://mega.nz/file/abcdefgh#abcdefghijklmnopqrstuvwxyz0123456789_-ABCDE",
        ] {
            validate_public_link(link).unwrap();
        }
    }
}
