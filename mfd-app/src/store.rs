//! What the app remembers: who it is, and the PCs it has paired with (pcs.json, last used first).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use mfd_proto::pairing::random;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
pub struct SavedPc {
    pub name: String,
    pub addr: SocketAddr,
    pub secret: [u8; 32],
}

#[derive(Serialize, Deserialize)]
pub struct Saved {
    pub device: [u8; 16],
    pub pcs: Vec<SavedPc>,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("pcs.json")
}

impl Saved {
    /// A missing or damaged file starts fresh: the tablet pairs again.
    pub fn load(dir: &Path) -> Saved {
        std::fs::read(file(dir)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_else(|| Saved { device: random(), pcs: Vec::new() })
    }

    /// Put this PC first: it's the one to connect to next time.
    pub fn remember(&mut self, pc: SavedPc) {
        self.pcs.retain(|p| p.name != pc.name);
        self.pcs.insert(0, pc);
    }

    pub fn save(&self, dir: &Path) {
        let written = serde_json::to_vec(self).map_err(std::io::Error::other).and_then(|t| {
            let new = dir.join("pcs.json.new");
            std::fs::write(&new, t)?;
            std::fs::rename(new, file(dir))
        });
        if let Err(e) = written {
            eprintln!("star-panel-mfd: could not remember the PC: {e}");
        }
    }
}
