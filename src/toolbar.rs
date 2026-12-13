//! Bottom-bar preferences are separate from the launchers that manage games.
use crate::scan::{Action, Launcher};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Toolbar {
    order: Vec<String>,
    hidden: BTreeSet<String>,
    custom: Vec<PathBuf>,
}

#[derive(Clone)]
pub struct Shortcut {
    pub id: String,
    pub name: String,
    pub action: Action,
    pub icon: Option<PathBuf>,
    pub hidden: bool,
    pub custom: bool,
    pub social: bool,
}

impl Toolbar {
    pub fn shortcuts<'a>(&self, detected: impl Iterator<Item = &'a Launcher>) -> Vec<Shortcut> {
        let mut apps = Vec::new();
        for launcher in detected {
            let id = launcher.name.to_owned();
            apps.push(Shortcut {
                name: id.clone(),
                action: launcher.open.clone(),
                icon: launcher.icon.clone(),
                hidden: self.hidden.contains(&id),
                custom: false,
                social: launcher.platform.is_none(),
                id,
            });
        }
        for path in &self.custom {
            apps.push(Shortcut {
                id: custom_id(path),
                name: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                action: Action::Exe { path: path.clone(), args: vec![], working_dir: None },
                icon: None,
                hidden: false,
                custom: true,
                social: false,
            });
        }
        apps.sort_by_key(|a| (a.hidden, self.order.iter().position(|key| key == &a.id).unwrap_or(usize::MAX)));
        apps
    }

    pub fn add(&mut self, path: PathBuf, apps: &[Shortcut]) -> Result<(), String> {
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            return Err("Choose an application ending in .exe.".into());
        }
        if let Some(existing) = apps.iter().find(|a| {
            matches!(&a.action, Action::Exe {path:p,..}
            if p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
        }) {
            if existing.hidden {
                self.show(&existing.id);
                return Ok(());
            }
            return Err(format!("Already added as {}.", existing.name));
        }
        self.remember(apps);
        self.order.push(custom_id(&path));
        self.custom.push(path);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) {
        if id.starts_with("custom:") {
            self.custom.retain(|path| custom_id(path) != id);
            self.order.retain(|key| key != id);
        } else {
            self.hidden.insert(id.into());
        }
    }

    pub fn show(&mut self, id: &str) {
        self.hidden.remove(id);
    }

    fn remember(&mut self, apps: &[Shortcut]) {
        for app in apps {
            if !self.order.contains(&app.id) {
                self.order.push(app.id.clone());
            }
        }
    }

    /// Move to the target slot, preserving the order of everything in between.
    pub fn move_app(&mut self, apps: &[Shortcut], id: &str, target: &str) {
        let visible = |key: &str| apps.iter().any(|a| a.id == key && !a.hidden);
        if id == target || !visible(id) || !visible(target) {
            return;
        }
        self.remember(apps);
        let index = |key: &str| self.order.iter().position(|s| s == key).unwrap();
        let (from, to) = (index(id), index(target));
        let moved = self.order.remove(from);
        self.order.insert(to, moved);
    }

    pub fn automatic_order(&self) -> bool {
        self.order.is_empty()
    }
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.custom.iter()
    }
}

fn custom_id(path: &std::path::Path) -> String {
    format!("custom:{}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scan::Platform, settings::Settings};
    #[test]
    fn customisations_survive_rescans_and_old_settings_still_discover_apps() {
        let mut bar = serde_json::from_str::<Settings>("{}").unwrap().toolbar;
        let steam = Launcher::from_exe(Platform::Steam, "Steam", "steam.exe".into());
        let epic = Launcher::from_exe(Platform::Epic, "Epic", "epic.exe".into());
        let apps = bar.shortcuts([&steam, &epic].into_iter());
        assert_eq!(apps[0].name, "Steam");
        bar.add("Music.exe".into(), &apps).unwrap();
        let apps = bar.shortcuts([&steam, &epic].into_iter());
        let id = &apps[2].id;
        assert!(bar.add("music.EXE".into(), &apps).is_err());
        assert!(bar.add("readme.txt".into(), &apps).is_err());
        bar.move_app(&apps, id, "Steam");
        let apps = bar.shortcuts([&steam, &epic].into_iter());
        assert_eq!(apps[0].name, "Music");
        assert_eq!(apps[1].name, "Steam");
        bar.move_app(&apps, id, "Epic");
        assert_eq!(bar.shortcuts([&steam, &epic].into_iter())[2].name, "Music");
        bar.move_app(&apps, id, "Steam");
        bar.remove("Steam");
        let mut bar: Toolbar = serde_json::from_str(&serde_json::to_string(&bar).unwrap()).unwrap();
        let apps = bar.shortcuts([&epic, &steam].into_iter());
        assert_eq!(apps[0].name, "Music");
        assert!(matches!(&apps[0].action, Action::Exe {path,..} if path.to_str()==Some("Music.exe")));
        assert!(apps[2].hidden);
        bar.show("Steam");
        bar.remove(id);

        let apps = bar.shortcuts([&epic, &steam].into_iter());
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "Steam");
        assert_eq!(apps[1].name, "Epic");
    }
}
