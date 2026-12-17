use crate::logging;
use egui::{ColorImage, TextureHandle, TextureOptions};
use ruina_extract::ArtIndex;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc};
use std::thread;

enum ThumbMsg {
    Ready(String, ColorImage),
    Failed(String),
}

pub struct ThumbCache {
    textures: HashMap<String, TextureHandle>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    req_tx: mpsc::Sender<String>,
    resp_rx: mpsc::Receiver<ThumbMsg>,
    art: Arc<ArtIndex>,
}

impl ThumbCache {
    pub fn new(art: Arc<ArtIndex>) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<String>();
        let (resp_tx, resp_rx) = mpsc::channel::<ThumbMsg>();
        let art_bg = Arc::clone(&art);
        thread::spawn(move || {
            while let Ok(key) = req_rx.recv() {
                let res = (|| -> anyhow::Result<ColorImage> {
                    let png = art_bg.ensure_thumbnail(&key, 96)?;
                    let dyn_img = image::open(&png)?;
                    let rgba = dyn_img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    Ok(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
                })();
                match res {
                    Ok(img) => {
                        let _ = resp_tx.send(ThumbMsg::Ready(key, img));
                    }
                    Err(e) => {
                        logging::log_line(&format!("Thumbnail decode failed for '{key}': {e}"));
                        let _ = resp_tx.send(ThumbMsg::Failed(key));
                    }
                }
            }
        });
        Self {
            textures: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            req_tx,
            resp_rx,
            art,
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let mut loaded_any = false;
        while let Ok(msg) = self.resp_rx.try_recv() {
            match msg {
                ThumbMsg::Ready(key, img) => {
                    self.pending.remove(&key);
                    let tex = ctx.load_texture(&key, img, TextureOptions::LINEAR);
                    self.textures.insert(key, tex);
                    loaded_any = true;
                }
                ThumbMsg::Failed(key) => {
                    self.pending.remove(&key);
                    self.failed.insert(key);
                }
            }
        }
        if loaded_any {
            ctx.request_repaint();
        }
    }

    pub fn has_art(&self, key: &str) -> bool {
        !key.is_empty() && !self.failed.contains(key) && self.art.has_art(key)
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn get_or_request(&mut self, key: &str) -> Option<&TextureHandle> {
        if key.is_empty() || self.failed.contains(key) {
            return None;
        }
        if let Some(t) = self.textures.get(key) {
            return Some(t);
        }
        if !self.pending.contains(key) && self.art.has_art(key) {
            self.pending.insert(key.to_string());
            let _ = self.req_tx.send(key.to_string());
        } else if !self.art.has_art(key) {
            self.failed.insert(key.to_string());
        }
        None
    }
}
