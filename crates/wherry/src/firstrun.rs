use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Frame, Margin, RichText, Stroke};

use crate::app::WherryApp;
use crate::sites;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportOffer {
    pub path: PathBuf,
    pub sites: usize,
}

pub fn find_offer(paths: &[PathBuf]) -> Option<ImportOffer> {
    paths.iter().find_map(|p| offer_for(p))
}

fn offer_for(path: &Path) -> Option<ImportOffer> {
    let text = std::fs::read_to_string(path).ok()?;
    let parsed = sites::filezilla::parse_sitemanager(&text).ok()?;
    (!parsed.sites.is_empty()).then(|| ImportOffer { path: path.to_path_buf(), sites: parsed.sites.len() })
}

pub fn offer_text(sites: usize) -> String {
    if sites == 1 {
        "FileZilla has 1 saved site on this computer.".to_string()
    } else {
        format!("FileZilla has {sites} saved sites on this computer.")
    }
}

impl WherryApp {
    pub(crate) fn import_banner(&mut self, ui: &mut egui::Ui) {
        let Some(offer) = self.import_offer.clone() else { return };
        let dark = ui.visuals().dark_mode;
        let fill = if dark { Color32::from_rgb(30, 46, 68) } else { Color32::from_rgb(226, 238, 252) };
        let line = if dark { Color32::from_rgb(60, 90, 130) } else { Color32::from_rgb(160, 190, 230) };
        let mut import = false;
        let mut dismiss = false;
        egui::Panel::top("import_banner")
            .frame(Frame::new().fill(fill).stroke(Stroke::new(1.0, line)).inner_margin(Margin::symmetric(10, 5)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(offer_text(offer.sites)).strong());
                    ui.label("Bring them into Wherry, folders included.");
                    ui.add_space(8.0);
                    if ui.button("Import sites").clicked() {
                        import = true;
                    }
                    if ui.button("Not now").clicked() {
                        dismiss = true;
                    }
                });
            });
        if import {
            match sites::import_filezilla_file(&offer.path, &mut self.store) {
                Ok(r) => {
                    self.log.status("app", format!("FileZilla import from {}: {}", offer.path.display(), r.summary()));
                    for w in r.warnings.iter().chain(r.skipped.iter()) {
                        self.log.status("app", w.clone());
                    }
                    self.site_manager.open = true;
                }
                Err(e) => self.error("Import failed", format!("Could not import {}: {e}", offer.path.display())),
            }
        }
        if import || dismiss {
            self.import_offer = None;
            self.settings.import_offer_dismissed = true;
            self.save_settings();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<FileZilla3><Servers>
<Server><Host>a.example</Host><Port>22</Port><Protocol>1</Protocol><User>u</User><Name>A</Name></Server>
<Folder>Work<Server><Host>b.example</Host><Port>21</Port><Protocol>0</Protocol><User>v</User><Name>B</Name></Server></Folder>
</Servers></FileZilla3>"#;

    #[test]
    fn offers_the_first_sitemanager_with_sites() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.xml");
        std::fs::write(&empty, "<FileZilla3><Servers/></FileZilla3>").unwrap();
        let full = dir.path().join("sitemanager.xml");
        std::fs::write(&full, XML).unwrap();
        let missing = dir.path().join("missing.xml");
        let offer = find_offer(&[missing, empty.clone(), full.clone()]).unwrap();
        assert_eq!(offer, ImportOffer { path: full, sites: 2 });
        assert_eq!(find_offer(&[empty]), None);
        assert_eq!(offer_text(2), "FileZilla has 2 saved sites on this computer.");
        assert_eq!(offer_text(1), "FileZilla has 1 saved site on this computer.");
    }
}
