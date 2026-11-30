//! Keeps an open assembly current with the files of its components. Once a second the
//! files it has read (parts and subassemblies, at every depth) are checked; when one has
//! been saved, replaced, removed or put back since, it is read again and the assembly is
//! solved again, so the view, the tree and the bill of materials follow at once. Changed
//! parts are read and rebuilt on another thread, so a large part never holds up the
//! window; subassembly files are small and are read again when the assembly is solved.
//! A change to a component file is not an edit of the assembly, so it is not an undo
//! step; if it moves components, the assembly then has unsaved changes, which is true.

use super::AnvilApp;
use anvil_model::assembly::{file_stamp, is_assembly_path, load_part_file, FileStamp, LoadedPart};
use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::thread::JoinHandle;

/// How often the component files are checked, in seconds.
const CHECK_EVERY: f64 = 1.0;

/// A part file read again, in each configuration the assembly uses.
struct Reloaded {
    path: String,
    stamp: FileStamp,
    parts: Vec<(Option<String>, Result<LoadedPart, String>)>,
}

/// Changed component files being read again.
pub(super) struct ReloadJob {
    rx: Receiver<Vec<Reloaded>>,
    thread: Option<JoinHandle<()>>,
    /// Every file that changed, parts and subassemblies.
    files: Vec<String>,
    /// The subassembly files among them, read again when the parts are taken in.
    assemblies: Vec<String>,
}

/// The part files to read again, with where they are and the configurations in use.
type Work = Vec<(String, PathBuf, Vec<Option<String>>)>;

fn read_again(work: Work) -> Vec<Reloaded> {
    work.into_iter()
        .map(|(path, file, configurations)| {
            // Taken before reading, so a save during the read is caught next time.
            let stamp = file_stamp(&file);
            let parts = configurations
                .into_iter()
                .map(|c| {
                    let part = load_part_file(&file, &path, c.as_deref());
                    (c, part)
                })
                .collect();
            Reloaded { path, stamp, parts }
        })
        .collect()
}

/// The files' names, for the status line: all of them when there are few.
fn names(files: &[String]) -> String {
    let name = |p: &String| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string();
    match files {
        [one] => name(one),
        [a, b] => format!("{} and {}", name(a), name(b)),
        [a, b, c] => format!("{}, {} and {}", name(a), name(b), name(c)),
        more => format!("{} component files", more.len()),
    }
}

impl AnvilApp {
    /// Runs every frame: takes in files read again and, once a second, checks for more.
    pub(super) fn component_files_tick(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let Some(s) = &mut self.asm else { return };
        // Not while a component is dragged: the drag holds the assembly as it began.
        if s.drag.is_some() {
            return;
        }
        if s.reload.is_some() {
            if !self.take_in_reloaded() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            return;
        }
        if now - s.files_checked >= CHECK_EVERY {
            s.files_checked = now;
            self.check_component_files();
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(CHECK_EVERY));
    }

    /// Starts reading again the component files that changed on disk. Returns true when
    /// any had.
    pub(super) fn check_component_files(&mut self) -> bool {
        let Some(s) = &mut self.asm else { return false };
        if s.reload.is_some() {
            return false;
        }
        let files = s.parts.changed();
        if files.is_empty() {
            return false;
        }
        let (assemblies, part_files): (Vec<String>, Vec<String>) =
            files.iter().cloned().partition(|p| is_assembly_path(p));
        let work: Work = part_files
            .into_iter()
            .map(|p| {
                let file = s.parts.resolve(&p);
                let configurations = s.parts.configurations_of(&p);
                (p, file, configurations)
            })
            .collect();
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new().name("component files".into()).spawn(move || {
            let _ = tx.send(read_again(work));
        });
        match thread {
            Ok(t) => s.reload = Some(ReloadJob { rx, thread: Some(t), files, assemblies }),
            Err(_) => {
                // No thread to spare: forget the files, so solving reads them here.
                s.parts.forget(&files);
                self.component_files_changed(&files);
            }
        }
        true
    }

    /// Waits for files being read again (the harness and tests, so runs repeat).
    pub(super) fn finish_reload(&mut self) {
        if let Some(t) = self.asm.as_mut().and_then(|s| s.reload.as_mut()).and_then(|j| j.thread.take()) {
            let _ = t.join();
        }
        self.take_in_reloaded();
    }

    /// Takes in the files read again, when they are ready, and solves the assembly with
    /// them. Returns false while they are still being read.
    fn take_in_reloaded(&mut self) -> bool {
        let Some(s) = &mut self.asm else { return true };
        let Some(job) = &s.reload else { return true };
        let reloaded = match job.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => return false,
            // The thread stopped without an answer: the files are read here instead.
            Err(TryRecvError::Disconnected) => None,
        };
        let Some(job) = s.reload.take() else { return true };
        match reloaded {
            Some(reloaded) => {
                for r in reloaded {
                    s.parts.replace_part(&r.path, r.parts, r.stamp);
                }
                s.parts.forget(&job.assemblies);
            }
            None => s.parts.forget(&job.files),
        }
        self.component_files_changed(&job.files);
        true
    }

    /// Solves the assembly again after component files changed, and says so.
    fn component_files_changed(&mut self, files: &[String]) {
        let clean = self.asm.as_ref().is_some_and(|s| s.is_committed());
        self.refresh_assembly();
        self.interference_files_changed();
        self.show_assembly_scene();
        let Some(s) = &mut self.asm else { return };
        // Components the new files moved are not an edit to undo, so the next undo step
        // starts from here. An edit still being made keeps its own starting point.
        if clean {
            s.recommit();
        }
        let what = names(files);
        self.status = if s.load_errors.is_empty() {
            format!("{what} changed on disk; the assembly is up to date")
        } else {
            format!(
                "{what} changed on disk; the assembly is up to date, but {} component(s) could not be loaded",
                s.load_errors.len()
            )
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_line_names_a_few_files_and_counts_many() {
        let f = |v: &[&str]| names(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(f(&["sub/cube.anvprt"]), "cube.anvprt");
        assert_eq!(f(&["a.anvprt", "kit/b.anvasm"]), "a.anvprt and b.anvasm");
        assert_eq!(f(&["a.anvprt", "b.anvprt", "c.anvprt"]), "a.anvprt, b.anvprt and c.anvprt");
        assert_eq!(f(&["a", "b", "c", "d"]), "4 component files");
    }
}
