//! The paired tablets, in tablets.json: who they are and the secret each one signs in with.

use std::path::PathBuf;

use serde_json::{json, Value};

pub(super) struct Paired {
    pub id: [u8; 16],
    pub name: String,
    pub secret: [u8; 32],
}

pub(super) struct Store {
    file: PathBuf,
    pub tablets: Vec<Paired>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex<const N: usize>(s: Option<&str>) -> Option<[u8; N]> {
    let s = s.filter(|s| s.len() == N * 2 && s.is_ascii())?;
    let mut out = [0; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

impl Store {
    /// A missing or unreadable file means no paired tablets: they pair again.
    pub fn load(file: PathBuf) -> Self {
        let v: Value = std::fs::read(&file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or(Value::Null);
        let tablets = v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| Some(Paired { id: unhex(t["id"].as_str())?, name: t["name"].as_str()?.to_string(), secret: unhex(t["secret"].as_str())? }))
            .collect();
        Store { file, tablets }
    }

    pub fn secret(&self, id: [u8; 16]) -> Option<[u8; 32]> {
        self.tablets.iter().find(|t| t.id == id).map(|t| t.secret)
    }

    pub fn add(&mut self, tablet: Paired) -> std::io::Result<()> {
        self.tablets.retain(|t| t.id != tablet.id);
        self.tablets.push(tablet);
        self.save()
    }

    pub fn forget(&mut self, id: [u8; 16]) -> std::io::Result<()> {
        self.tablets.retain(|t| t.id != id);
        self.save()
    }

    fn save(&self) -> std::io::Result<()> {
        let list: Vec<Value> = self.tablets.iter().map(|t| json!({ "id": hex(&t.id), "name": t.name, "secret": hex(&t.secret) })).collect();
        crate::dirs::save(&self.file, Value::from(list).to_string())?;
        // the secrets press keys on this PC: nobody else on it needs to read them
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }
}
