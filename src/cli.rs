//! Shell operands are validated before starting the SDK. The transfer worker
//! reopens them with its normal filesystem boundaries at the point of use.
use crate::{
    Command, input,
    link::{self, Parsed},
    prompt, state,
    transfer::Boundary,
};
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
        public: Option<Public>,
        destination: PathBuf,
        overwrite: bool,
    },
    Put {
        sources: Vec<PathBuf>,
        destination: String,
    },
}

pub enum Public {
    Link(link::Link),
    Protected {
        link: Zeroizing<String>,
        password: Zeroizing<String>,
    },
}

/// Reads a public link, asking for a key or password the link doesn’t carry.
fn public(text: &str, cancel: &AtomicBool) -> Result<Public> {
    match link::parse(text)? {
        Parsed::Plain(mut link) => {
            if link.missing_key() {
                ensure!(
                    input::can_prompt(),
                    "This link has no decryption key. Add the key after # in the link."
                );
                link.set_key(&prompt("Decryption key: ", cancel)?)?;
            }
            Ok(Public::Link(link))
        }
        Parsed::Protected(link) => {
            ensure!(
                input::can_prompt(),
                "This link is password protected. Run the command in a terminal to enter the password."
            );
            let password = prompt("Link password: ", cancel)?;
            ensure!(!password.is_empty(), "Enter the link password");
            Ok(Public::Protected { link, password })
        }
    }
}

pub fn remote_path(path: &str) -> Result<()> {
    ensure!(path.starts_with('/'), "Remote paths must begin with /");
    path.split('/')
        .filter(|p| !p.is_empty())
        .try_for_each(state::named)
}

fn is_root(path: &str) -> bool {
    path.trim_matches('/').is_empty()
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
                let mut sources = if paths.is_empty() {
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
                let linked = sources
                    .iter()
                    .any(|s| !s.starts_with('/') && link::recognized(s));
                ensure!(
                    !linked || sources.len() == 1,
                    "Download a public link in its own command."
                );
                ensure!(
                    to.to_str().is_none_or(|to| !link::recognized(to)),
                    "The last argument must be a local directory. Download each public link in its own command."
                );
                let public = if linked {
                    Some(public(&std::mem::take(&mut sources)[0], cancel)?)
                } else {
                    sources.iter().try_for_each(|s| remote_path(s))?;
                    None
                };
                Boundary::new(Some(root))?.directory(&to)?;
                Ok(Some(Self::Get {
                    sources,
                    public,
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
    pub fn public_link(&self) -> Option<&Public> {
        match self {
            Self::Get { public, .. } => public.as_ref(),
            _ => None,
        }
    }
}
