use eframe::egui::{self, RichText, TextEdit};
use serde::{Deserialize, Serialize};

use crate::app::WherryApp;
use crate::model::Side;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Builtin {
    SystemFiles,
    EditorBackups,
    VersionControl,
}

impl Builtin {
    pub const ALL: [Builtin; 3] = [Builtin::SystemFiles, Builtin::EditorBackups, Builtin::VersionControl];

    pub fn label(self) -> &'static str {
        match self {
            Builtin::SystemFiles => "System files",
            Builtin::EditorBackups => "Editor backups",
            Builtin::VersionControl => "Version control folders",
        }
    }

    pub fn examples(self) -> &'static str {
        match self {
            Builtin::SystemFiles => ".DS_Store, Thumbs.db, desktop.ini",
            Builtin::EditorBackups => "*~, *.swp, *.bak",
            Builtin::VersionControl => ".git, .svn, .hg, CVS",
        }
    }

    pub fn patterns(self) -> &'static [&'static str] {
        match self {
            Builtin::SystemFiles => &[
                ".DS_Store",
                "._*",
                ".Spotlight-V100/",
                ".Trashes/",
                ".fseventsd/",
                "Thumbs.db",
                "ehthumbs.db",
                "desktop.ini",
                "$RECYCLE.BIN/",
            ],
            Builtin::EditorBackups => &["*~", "*.swp", "*.swo", "*.bak", ".#*", "#*#"],
            Builtin::VersionControl => &[".git/", ".svn/", ".hg/", ".bzr/", "CVS/", "_darcs/"],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SideFilters {
    pub builtins: Vec<Builtin>,
    pub custom: bool,
}

impl SideFilters {
    pub fn has(&self, b: Builtin) -> bool {
        self.builtins.contains(&b)
    }

    pub fn set(&mut self, b: Builtin, on: bool) {
        self.builtins.retain(|x| *x != b);
        if on {
            self.builtins.push(b);
            self.builtins.sort_by_key(|x| Builtin::ALL.iter().position(|y| y == x));
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterSettings {
    pub local: SideFilters,
    pub remote: SideFilters,
    pub custom: String,
    pub match_case: bool,
}

impl FilterSettings {
    pub fn side(&self, side: Side) -> &SideFilters {
        match side {
            Side::Local => &self.local,
            Side::Remote => &self.remote,
        }
    }

    pub fn side_mut(&mut self, side: Side) -> &mut SideFilters {
        match side {
            Side::Local => &mut self.local,
            Side::Remote => &mut self.remote,
        }
    }
}

pub fn split_patterns(text: &str) -> Vec<String> {
    text.split([',', '\n', '\r']).map(str::trim).filter(|p| !p.is_empty() && *p != "/").map(String::from).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    glob: Vec<char>,
    dirs_only: bool,
    fold_case: bool,
}

impl Rule {
    fn new(pattern: &str, fold_case: bool) -> Rule {
        let (body, dirs_only) = match pattern.strip_suffix('/') {
            Some(b) => (b, true),
            None => (pattern, false),
        };
        let glob = if fold_case { body.to_lowercase().chars().collect() } else { body.chars().collect() };
        Rule { glob, dirs_only, fold_case }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Matcher {
    rules: Vec<Rule>,
}

impl Matcher {
    pub fn new(settings: &FilterSettings, side: Side) -> Matcher {
        let s = settings.side(side);
        let mut rules = Vec::new();
        for b in Builtin::ALL.iter().filter(|b| s.has(**b)) {
            rules.extend(b.patterns().iter().map(|p| Rule::new(p, true)));
        }
        if s.custom {
            rules.extend(split_patterns(&settings.custom).iter().map(|p| Rule::new(p, !settings.match_case)));
        }
        Matcher { rules }
    }

    pub fn is_active(&self) -> bool {
        !self.rules.is_empty()
    }

    pub fn hides(&self, name: &str, is_dir: bool) -> bool {
        if self.rules.is_empty() || name == ".." {
            return false;
        }
        let exact: Vec<char> = name.chars().collect();
        let mut folded: Option<Vec<char>> = None;
        self.rules.iter().any(|r| {
            if r.dirs_only && !is_dir {
                return false;
            }
            let n: &[char] =
                if r.fold_case { folded.get_or_insert_with(|| name.to_lowercase().chars().collect()) } else { &exact };
            glob_match(&r.glob, n)
        })
    }
}

pub fn glob_match(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((sp, sn)) = star {
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

impl WherryApp {
    pub(crate) fn apply_filters(&mut self) {
        let local = Matcher::new(&self.settings.filters, Side::Local);
        let remote = Matcher::new(&self.settings.filters, Side::Remote);
        self.local.set_filter(local);
        self.remote.set_filter(remote);
    }

    pub(crate) fn filters_menu(&mut self, ui: &mut egui::Ui) {
        ui.style_mut().visuals.widgets = ui.ctx().global_style().visuals.widgets.clone();
        let mut changed = false;
        for (side, title) in [(Side::Local, "Local files"), (Side::Remote, "Remote files")] {
            ui.label(RichText::new(title).strong());
            for b in Builtin::ALL {
                let mut on = self.settings.filters.side(side).has(b);
                if ui.checkbox(&mut on, b.label()).on_hover_text(b.examples()).changed() {
                    self.settings.filters.side_mut(side).set(b, on);
                    changed = true;
                }
            }
            let mut custom = self.settings.filters.side(side).custom;
            if ui.checkbox(&mut custom, "My patterns").changed() {
                self.settings.filters.side_mut(side).custom = custom;
                changed = true;
            }
            ui.separator();
        }
        ui.label("My patterns, separated by commas. A trailing / matches folders only.");
        changed |= ui
            .add(
                TextEdit::singleline(&mut self.settings.filters.custom)
                    .hint_text("*.log, node_modules/, build/")
                    .desired_width(300.0),
            )
            .changed();
        changed |= ui.checkbox(&mut self.settings.filters.match_case, "Match case").changed();
        if changed {
            self.save_settings();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(p: &str, n: &str) -> bool {
        glob_match(&p.chars().collect::<Vec<_>>(), &n.chars().collect::<Vec<_>>())
    }

    fn on(side: Side, builtins: &[Builtin], custom: &str, match_case: bool) -> Matcher {
        let mut f = FilterSettings { custom: custom.into(), match_case, ..FilterSettings::default() };
        let s = f.side_mut(side);
        s.builtins = builtins.to_vec();
        s.custom = !custom.is_empty();
        Matcher::new(&f, side)
    }

    #[test]
    fn globs() {
        assert!(g("*", ""));
        assert!(g("*", "anything"));
        assert!(g("*.swp", ".main.rs.swp"));
        assert!(!g("*.swp", "main.swpx"));
        assert!(g("*~", "notes.txt~"));
        assert!(!g("*~", "notes.txt"));
        assert!(g("a?c", "abc"));
        assert!(!g("a?c", "ac"));
        assert!(g("#*#", "#draft#"));
        assert!(!g("#*#", "#draft"));
        assert!(g("*a*b*c*", "xxaxxbxxcxx"));
        assert!(!g("*a*b*c*", "xxaxxcxxbxx"));
        assert!(g("ab*", "ab"));
        assert!(!g("", "a"));
        assert!(g("ünï*", "ünïcode"));
        assert!(g("**x", "abx"));
    }

    #[test]
    fn builtin_filters() {
        let m = on(Side::Local, &[Builtin::SystemFiles], "", false);
        assert!(m.is_active());
        assert!(m.hides(".DS_Store", false));
        assert!(m.hides("thumbs.db", false));
        assert!(m.hides("Desktop.ini", false));
        assert!(m.hides("._photo.jpg", false));
        assert!(m.hides(".Trashes", true));
        assert!(!m.hides(".Trashes", false));
        assert!(!m.hides("photo.jpg", false));
        assert!(!m.hides("..", true));
        let m = on(Side::Remote, &[Builtin::EditorBackups, Builtin::VersionControl], "", false);
        for name in ["main.rs~", ".main.rs.swp", "a.swo", "old.bak", ".#lock", "#auto#"] {
            assert!(m.hides(name, false), "{name}");
        }
        assert!(m.hides(".git", true));
        assert!(m.hides("CVS", true));
        assert!(!m.hides(".gitignore", false));
        assert!(!m.hides(".git", false));
        assert!(!m.hides("main.rs", false));
    }

    #[test]
    fn filters_are_per_side() {
        let mut f = FilterSettings::default();
        f.local.set(Builtin::SystemFiles, true);
        assert!(Matcher::new(&f, Side::Local).hides(".DS_Store", false));
        assert!(!Matcher::new(&f, Side::Remote).is_active());
        assert!(!Matcher::new(&f, Side::Remote).hides(".DS_Store", false));
        f.local.set(Builtin::SystemFiles, false);
        assert!(!Matcher::new(&f, Side::Local).is_active());
        f.custom = "*.log".into();
        assert!(!Matcher::new(&f, Side::Local).is_active());
        f.local.custom = true;
        assert!(Matcher::new(&f, Side::Local).hides("app.log", false));
    }

    #[test]
    fn custom_patterns_and_case() {
        let text = " *.log, node_modules/ \n\nbuild/,  ,  Makefile.OLD\r\n/";
        assert_eq!(split_patterns(text), vec!["*.log", "node_modules/", "build/", "Makefile.OLD"]);
        let m = on(Side::Local, &[], text, false);
        assert!(m.hides("server.LOG", false));
        assert!(m.hides("node_modules", true));
        assert!(!m.hides("node_modules", false));
        assert!(m.hides("makefile.old", false));
        let m = on(Side::Local, &[], text, true);
        assert!(!m.hides("server.LOG", false));
        assert!(m.hides("server.log", false));
        assert!(!m.hides("makefile.old", false));
        assert!(m.hides("Makefile.OLD", false));
        let m = on(Side::Local, &[Builtin::SystemFiles], "x", true);
        assert!(m.hides("THUMBS.DB", false));
    }

    #[test]
    fn side_filters_keep_a_stable_order() {
        let mut s = SideFilters::default();
        s.set(Builtin::VersionControl, true);
        s.set(Builtin::SystemFiles, true);
        s.set(Builtin::SystemFiles, true);
        assert_eq!(s.builtins, vec![Builtin::SystemFiles, Builtin::VersionControl]);
        s.set(Builtin::VersionControl, false);
        assert_eq!(s.builtins, vec![Builtin::SystemFiles]);
    }
}
