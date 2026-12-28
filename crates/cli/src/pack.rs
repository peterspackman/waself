//! Collects the files a program needs from this system.

use waself_lift::elf::{self, Image};
use waself_lift::link::{Item, Kind};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub struct Pack {
    pub files: BTreeMap<Vec<u8>, Item>,
    /// Library directories outside the built-in search path.
    pub extra_dirs: Vec<PathBuf>,
    loaded: HashSet<PathBuf>,
}

pub static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Where to read `p`: with `--root`, system directories are those in ROOT.
pub fn host(p: &Path) -> PathBuf {
    let system = |r: &Path| ["usr", "etc", "bin", "sbin", "lib", "lib64"].iter().any(|d| r.starts_with(d));
    match (ROOT.get(), p.strip_prefix("/")) {
        (Some(root), Ok(r)) if system(r) => root.join(r),
        _ => p.into(),
    }
}

/// `p` without symlinks.
pub fn real(p: &Path) -> Option<PathBuf> {
    let r = host(p).canonicalize().ok()?;
    match ROOT.get().and_then(|root| r.strip_prefix(root).ok()) {
        Some(r) => Some(Path::new("/").join(r)),
        None => Some(r),
    }
}

fn key(p: &Path) -> Vec<u8> {
    p.as_os_str().as_encoded_bytes().to_vec()
}

impl Pack {
    fn item(&mut self, at: &Path, mode: u32, mtime: i64, kind: Kind) {
        let path = key(at);
        self.files.insert(path.clone(), Item { path, mode: mode & 0o7777, mtime: mtime.clamp(0, u32::MAX as i64) as u32, kind });
    }

    pub fn text(&mut self, at: &str, s: &str) {
        self.item(Path::new(at), 0o644, 0, Kind::File(s.into()));
    }

    /// Adds a file under its own name, with the symlinks and directories leading to it. Returns its
    /// real path.
    pub fn same(&mut self, p: &Path) -> Result<PathBuf, String> {
        let p = std::path::absolute(p).map_err(|e| e.to_string())?;
        let mut todo: Vec<PathBuf> = p.components().rev().map(|c| PathBuf::from(c.as_os_str())).collect();
        let mut at = PathBuf::new();
        let mut hops = 0;
        while let Some(c) = todo.pop() {
            match c.components().next() {
                Some(Component::RootDir) => at = "/".into(),
                Some(Component::ParentDir) => {
                    at.pop();
                }
                Some(Component::CurDir) | None => {}
                _ => {
                    at.push(&c);
                    let m = std::fs::symlink_metadata(host(&at)).map_err(|e| format!("{}: {e}", at.display()))?;
                    if m.is_symlink() {
                        hops += 1;
                        if hops > 40 {
                            return Err(format!("{}: too many links", p.display()));
                        }
                        let t = std::fs::read_link(host(&at)).map_err(|e| e.to_string())?;
                        self.item(&at, 0o777, m.mtime(), Kind::Link(key(&t)));
                        at.pop();
                        todo.extend(t.components().rev().map(|c| PathBuf::from(c.as_os_str())));
                    } else if m.is_dir() {
                        self.item(&at, m.permissions().mode(), m.mtime(), Kind::Dir);
                    } else if !self.files.contains_key(&key(&at)) {
                        let d = std::fs::read(host(&at)).map_err(|e| format!("{}: {e}", at.display()))?;
                        self.item(&at, m.permissions().mode(), m.mtime(), Kind::File(d));
                    }
                }
            }
        }
        Ok(at)
    }

    pub fn at(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        self.copy(from, to, &["__pycache__"])
    }

    /// Adds a directory, skipping these names; one that ends in a dot is a prefix.
    pub fn tree(&mut self, d: &Path, without: &[&str]) -> Result<(), String> {
        let real = self.same(d)?;
        self.copy(&real, &real, without)
    }

    pub fn copy(&mut self, from: &Path, to: &Path, without: &[&str]) -> Result<(), String> {
        let read = host(from);
        let m = std::fs::symlink_metadata(&read).map_err(|e| format!("{}: {e}", from.display()))?;
        let mode = m.permissions().mode();
        if m.is_symlink() {
            let t = std::fs::read_link(&read).map_err(|e| e.to_string())?;
            self.item(to, 0o777, m.mtime(), Kind::Link(key(&t)));
        } else if m.is_dir() {
            self.item(to, mode, m.mtime(), Kind::Dir);
            let mut l: Vec<_> = std::fs::read_dir(&read).map_err(|e| format!("{}: {e}", from.display()))?.flatten().map(|e| e.file_name()).collect();
            l.sort();
            for n in l {
                let s = n.to_string_lossy();
                if !without.iter().any(|w| if w.ends_with('.') { s.starts_with(w) } else { s == *w }) {
                    self.copy(&from.join(&n), &to.join(&n), without)?;
                }
            }
        } else if m.is_file() {
            let d = std::fs::read(&read).map_err(|e| format!("{}: {e}", from.display()))?;
            self.item(to, mode, m.mtime(), Kind::File(d));
        }
        Ok(())
    }

    pub fn data(&self, p: &Path) -> Option<&[u8]> {
        match &self.files.get(&key(p))?.kind {
            Kind::File(d) => Some(d),
            _ => None,
        }
    }

    pub fn elves(&self) -> Vec<Vec<u8>> {
        self.files.iter().filter(|(_, i)| matches!(&i.kind, Kind::File(d) if elf::is_elf(d))).map(|(k, _)| k.clone()).collect()
    }

    pub fn has_dynamic(&self) -> bool {
        self.files.values().any(|i| matches!(&i.kind, Kind::File(d) if elf::is_elf(d) && Image::headers(d).is_ok_and(|h| h.interp.is_some())))
    }

    /// Adds the loader and libraries of every ELF file so far.
    pub fn libraries(&mut self) -> Result<Vec<String>, String> {
        let mut missing = vec![];
        let env_dirs: Vec<PathBuf> = std::env::var("LD_LIBRARY_PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
        let std_dirs: [PathBuf; 6] = ["/lib/x86_64-linux-gnu", "/usr/lib/x86_64-linux-gnu", "/lib64", "/usr/lib64", "/lib", "/usr/lib"].map(PathBuf::from);
        let conf_dirs = configured(Path::new("/etc/ld.so.conf"));
        loop {
            let new: Vec<PathBuf> = self
                .files
                .iter()
                .filter(|(_, i)| matches!(&i.kind, Kind::File(d) if elf::is_elf(d)))
                .map(|(k, _)| PathBuf::from(String::from_utf8_lossy(k).into_owned()))
                .filter(|p| !self.loaded.contains(p))
                .collect();
            if new.is_empty() {
                return Ok(missing);
            }
            for p in new {
                self.loaded.insert(p.clone());
                let Ok(im) = Image::headers(self.data(&p).unwrap()) else { continue };
                if let Some(i) = &im.interp {
                    self.same(Path::new(i)).map_err(|e| format!("{e} (the program loader of {})", p.display()))?;
                }
                let origin = p.parent().unwrap_or(Path::new("/")).to_string_lossy().into_owned();
                let mut dirs: Vec<PathBuf> = vec![];
                if let Some(r) = &im.runpath {
                    dirs.extend(r.split(':').map(|d| d.replace("$ORIGIN", &origin).replace("${ORIGIN}", &origin).into()));
                }
                let own = dirs.len();
                dirs.extend(env_dirs.iter().cloned());
                let std = dirs.len();
                dirs.extend(std_dirs.iter().cloned());
                let conf = dirs.len();
                dirs.extend(conf_dirs.iter().cloned());
                for n in &im.needed {
                    if n.contains('/') {
                        self.same(Path::new(n))?;
                        continue;
                    }
                    let found = dirs.iter().position(|d| is_elf_file(&d.join(n)));
                    match found {
                        Some(i) => {
                            self.same(&dirs[i].join(n))?;
                            if (own..std).contains(&i) || i >= conf {
                                let d = dirs[i].clone();
                                if !self.extra_dirs.contains(&d) {
                                    self.extra_dirs.push(d);
                                }
                            }
                        }
                        None => missing.push(format!("{n} (needed by {})", p.display())),
                    }
                }
            }
        }
    }
}

fn is_elf_file(p: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(host(p)) else { return false };
    let Ok(m) = f.metadata() else { return false };
    if !m.is_file() || m.len() <= 64 {
        return false;
    }
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == *b"\x7fELF"
}

/// The directories named in `ld.so.conf` and the files it includes.
fn configured(p: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for l in std::fs::read_to_string(host(p)).unwrap_or_default().lines() {
        let l = l.split('#').next().unwrap().trim();
        if let Some(g) = l.strip_prefix("include ") {
            // Only handles the form `/etc/ld.so.conf.d/*.conf`.
            let d = Path::new(g.trim()).parent().unwrap_or(Path::new("/"));
            let mut v: Vec<_> = std::fs::read_dir(host(d)).into_iter().flatten().flatten().map(|e| d.join(e.file_name())).collect();
            v.sort();
            v.iter().filter(|f| f.extension().is_some_and(|e| e == "conf")).for_each(|f| out.extend(configured(f)));
        } else if l.starts_with('/') {
            out.push(l.into());
        }
    }
    out
}

pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        return host(Path::new(name)).is_file().then(|| std::path::absolute(name).unwrap());
    }
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':').map(|d| Path::new(d).join(name)).find(|p| host(p).metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}
