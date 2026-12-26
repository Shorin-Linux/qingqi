//! Finding icon files the way the icon theme specification says.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;

struct Dir { path: String, size: i32, scale: i32, min: i32, max: i32, /** Where it really is. Themes list many folders that aren't there. */ at: OnceCell<Vec<PathBuf>> }
struct Theme { roots: Vec<PathBuf>, dirs: Vec<Dir>, parents: Vec<String> }

pub struct Icons { name: String, chain: OnceCell<Vec<Theme>>, found: RefCell<HashMap<(String, i32), Option<PathBuf>>> }

fn bases() -> Vec<PathBuf> { [crate::data_dir().join("icons"), crate::home().join(".icons")].into_iter().chain(crate::data_dirs().into_iter().map(|d| d.join("icons"))).collect() }

fn read(name: &str) -> Option<Theme> {
    let roots: Vec<PathBuf> = bases().into_iter().map(|b| b.join(name)).filter(|r| r.is_dir()).collect();
    let text = roots.iter().find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok())?;
    let (mut t, mut head) = (Theme { roots, dirs: vec![], parents: vec![] }, true);
    let mut kind = "Threshold";
    for l in text.lines() {
        if let Some(s) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) { head = s == "Icon Theme"; kind = "Threshold"; if !head { t.dirs.push(Dir { path: s.into(), size: 0, scale: 1, min: 0, max: 0, at: OnceCell::new() }); } continue; }
        let Some((k, v)) = l.split_once('=') else { continue };
        if head { if k.trim() == "Inherits" { t.parents = v.split(',').map(|p| p.trim().into()).collect(); } continue; }
        let (Some(d), n) = (t.dirs.last_mut(), v.trim().parse().unwrap_or(0)) else { continue };
        match k.trim() {
            "Size" => { d.size = n; let by = if kind == "Threshold" { 2 } else { 0 }; if d.min == 0 { d.min = n - by; } if d.max == 0 { d.max = n + by; } }
            "Scale" => d.scale = n.max(1), "MinSize" => d.min = n, "MaxSize" => d.max = n,
            "Type" => { if v.trim() == "Fixed" { (d.min, d.max) = (d.size, d.size); } kind = if v.trim() == "Fixed" { "Fixed" } else if v.trim() == "Scalable" { "Scalable" } else { "Threshold" }; if kind == "Scalable" && d.min == d.size - 2 && d.max == d.size + 2 { (d.min, d.max) = (d.size, d.size); } }
            _ => {}
        }
    }
    t.dirs.retain(|d| d.size > 0);
    Some(t)
}

impl Icons {
    pub fn new(name: &str) -> Self { Icons { name: name.into(), chain: OnceCell::new(), found: RefCell::default() } }

    fn chain(&self) -> &[Theme] {
        self.chain.get_or_init(|| {
            let (mut names, mut out, mut i) = (vec![self.name.clone()], vec![], 0);
            while i < names.len() {
                if let Some(t) = read(&names[i]) { for p in &t.parents { if p != "hicolor" && !names.contains(p) { names.push(p.clone()); } } out.push(t); }
                i += 1;
            }
            // A theme that's gone shouldn't leave the window without pictures.
            if !names.iter().any(|n| n == "Adwaita") { out.extend(read("Adwaita")); }
            out.extend(read("hicolor"));
            out
        })
    }

    /// The file for the first name any theme has, best for `size` points shown as `px` pixels.
    pub fn find(&self, names: &[&str], size: f32, px: u32) -> Option<PathBuf> {
        names.iter().find_map(|n| {
            // A bare path is what some programs give as their icon.
            if n.starts_with('/') { return Some(PathBuf::from(n)).filter(|p| p.exists()); }
            // Symbolic icons are drawn for their own size: 16 stays 16 however fine the screen.
            let want = if n.ends_with("-symbolic") { size.round() as i32 } else { px as i32 };
            self.found.borrow_mut().entry(((*n).into(), want)).or_insert_with(|| self.look(n, want)).clone()
        })
    }

    fn look(&self, n: &str, want: i32) -> Option<PathBuf> {
        for t in self.chain() {
            let mut best: Option<(i32, PathBuf)> = None;
            for d in &t.dirs {
                let off = if want < d.min * d.scale { d.min * d.scale - want } else if want > d.max * d.scale { want - d.max * d.scale } else { 0 };
                if best.as_ref().is_some_and(|b| b.0 <= off) { continue; }
                if let Some(f) = d.at.get_or_init(|| t.roots.iter().map(|r| r.join(&d.path)).filter(|p| p.is_dir()).collect()).iter().flat_map(|p| ["svg", "png"].map(|x| p.join(format!("{n}.{x}")))).find(|f| f.exists()) { best = Some((off, f)); }
            }
            if let Some((_, f)) = best { return Some(f); }
        }
        crate::data_dirs().iter().flat_map(|d| ["svg", "png"].map(|x| d.join("pixmaps").join(format!("{n}.{x}")))).find(|f| f.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_what_every_desktop_has() {
        let i = Icons::new("Adwaita");
        let f = i.find(&["surely-not-there", "folder"], 64.0, 83).unwrap();
        assert!(f.file_stem().unwrap() == "folder" && f.exists(), "{f:?}");
        assert!(i.find(&["go-up-symbolic"], 16.0, 21).unwrap().to_string_lossy().contains("symbolic"));
        assert_eq!(i.find(&["surely-not-there"], 16.0, 16), None);
    }
}
