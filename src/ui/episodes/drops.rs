use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use gpui::{prelude::*, *};

use super::{Editor, Episode, Episodes, Project, file_picker, video_order};
use crate::{
    formats::{self, Format},
    media,
    ui::{media_workflows::MediaJob, palette, settings::Settings},
};

#[derive(Clone)]
pub(super) enum Destination {
    Canvas,
    Root,
    Folder(String),
    Tab(usize),
}

#[derive(Clone)]
pub(super) struct Dragged(pub BTreeSet<usize>);

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div()
            .rounded(px(6.))
            .py(px(5.))
            .px(px(10.))
            .bg(rgb(p.selected()))
            .text_color(rgb(p.accent_text()))
            .child(if self.0.len() == 1 {
                "Move video".to_owned()
            } else {
                format!("Move {} videos", self.0.len())
            })
    }
}

impl Episodes {
    // All tab metadata uses display indices. Reorder inactive documents in
    // place and keep the active decoder and its editor state alive.
    fn move_before(&mut self, moved: &BTreeSet<usize>, target: usize) {
        if moved.contains(&target) || moved.is_empty() {
            return;
        }
        let group = self.groups.get(&target).cloned();
        self.assign_group(moved, group.as_deref());
        let mut order: Vec<_> = (0..=self.others.len())
            .filter(|i| !moved.contains(i))
            .collect();
        let at = order.iter().position(|&i| i == target).unwrap();
        order.splice(at..at, moved.iter().copied());
        let mut remap = vec![0; order.len()];
        for (i, old) in order.into_iter().enumerate() {
            remap[old] = i;
        }
        let mut inactive = std::mem::take(&mut self.others)
            .into_iter()
            .enumerate()
            .map(|(slot, ep)| {
                let i = slot + usize::from(slot >= self.active);
                (remap[i], ep)
            })
            .collect::<Vec<_>>();
        inactive.sort_by_key(|(i, _)| *i);
        self.others = inactive.into_iter().map(|(_, ep)| ep).collect();
        self.active = remap[self.active];
        for i in &mut self.recent {
            *i = remap[*i];
        }
        for map in [&mut self.titles, &mut self.groups] {
            *map = std::mem::take(map)
                .into_iter()
                .map(|(i, val)| (remap[i], val))
                .collect();
        }
    }
}

struct Pair {
    video: Option<PathBuf>,
    subtitles: Option<PathBuf>,
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

fn pair_files(mut files: Vec<PathBuf>) -> Result<Vec<Pair>> {
    files.sort_by(|a, b| video_order(a, b));
    let (subs, videos): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|p| Format::from_path(p).is_ok());
    if videos.is_empty() {
        return Ok(subs
            .into_iter()
            .map(|subtitles| Pair {
                video: None,
                subtitles: Some(subtitles),
            })
            .collect());
    }
    let single = videos.len() == 1 && subs.len() == 1;
    let mut pairs = videos
        .into_iter()
        .map(|video| Pair {
            video: Some(video),
            subtitles: None,
        })
        .collect::<Vec<_>>();
    for sub in subs {
        let name = stem(&sub);
        let exact = pairs
            .iter()
            .any(|pair| stem(pair.video.as_ref().unwrap()) == name);
        let mut matching = pairs.iter_mut().filter(|pair| {
            let video = stem(pair.video.as_ref().unwrap());
            single
                || if exact {
                    video == name
                } else {
                    name.strip_prefix(&video)
                        .is_some_and(|suffix| suffix.starts_with('.'))
                }
        });
        let Some(pair) = matching.next() else {
            anyhow::bail!(
                "No matching video for {}. Drop it on a tab instead.",
                sub.display()
            );
        };
        ensure!(
            matching.next().is_none() && pair.subtitles.is_none(),
            "Ambiguous subtitle match for {}. Drop one subtitle file onto its tab.",
            sub.display()
        );
        pair.subtitles = Some(sub);
    }
    Ok(pairs)
}

struct Imported {
    project: Project,
    has_subtitles: bool,
    title: Option<String>,
    warnings: Vec<&'static str>,
}

fn prepare(pair: Pair, remove_unused: bool) -> Result<Imported> {
    let has_subtitles = pair.subtitles.is_some();
    let (mut project, warnings) = if let Some(path) = &pair.subtitles {
        let (project, warnings) = formats::read(path)?;
        let (mut project, warnings) = formats::for_editing(project, warnings);
        if remove_unused {
            project.retain_used_styles();
        }
        project.separate_layer_overlaps();
        (project, warnings)
    } else {
        (Project::default(), Vec::new())
    };
    let mut title = None;
    if let Some(video) = pair.video {
        ensure!(video.is_file(), "Drop individual video files");
        let (size, fps) = media::probe_video(&video)?
            .with_context(|| format!("No video stream in {}", video.display()))?;
        project.media = Some(video);
        project.fps = fps;
        project.fit_video_canvas(size);
    } else if let Some(sub) = pair.subtitles {
        title = sub
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            .map(str::to_owned);
    }
    Ok(Imported {
        project,
        has_subtitles,
        title,
        warnings,
    })
}

impl Editor {
    pub(super) fn drop_target<E: InteractiveElement>(
        &self,
        row: E,
        dest: Destination,
        cx: &Context<Self>,
    ) -> E {
        let p = palette(cx);
        let internal = dest.clone();
        let highlight = !matches!(dest, Destination::Root);
        row.drag_over::<Dragged>(move |style, _, _, _| {
            if highlight {
                style.bg(rgb(p.selection()))
            } else {
                style
            }
        })
        .drag_over::<ExternalPaths>(move |style, _, _, _| {
            if highlight {
                style.bg(rgb(p.selection()))
            } else {
                style
            }
        })
        .on_drop(cx.listener(move |editor, drag: &Dragged, _, cx| {
            if !editor.can_change_episode() {
                return;
            }
            match &internal {
                Destination::Folder(folder) => editor.move_videos(&drag.0, Some(folder), cx),
                Destination::Root => editor.move_videos(&drag.0, None, cx),
                Destination::Tab(target) => {
                    editor.episodes.move_before(&drag.0, *target);
                    editor.clear_video_selection();
                    cx.notify();
                }
                Destination::Canvas => {}
            }
        }))
        .on_drop(
            cx.listener(move |editor, files: &ExternalPaths, window, cx| {
                editor.receive_files(files.paths().to_vec(), dest.clone(), window, cx)
            }),
        )
    }

    pub(in crate::ui) fn drop_files(
        &mut self,
        files: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.receive_files(files.paths().to_vec(), Destination::Canvas, window, cx);
    }

    pub(super) fn pick_videos(
        &mut self,
        dest: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_episode() {
            return;
        }
        let replace = matches!(dest, Destination::Tab(_));
        self.pick_files(
            file_picker::Request {
                title: if replace {
                    "Replace video"
                } else {
                    "Add videos to project"
                },
                directory: self.file_directory(true),
                filter: file_picker::Filter::Any,
                output: None,
            },
            !replace,
            window,
            cx,
            move |editor, paths, window, cx| editor.receive_files(paths, dest, window, cx),
        );
    }

    fn receive_files(
        &mut self,
        files: Vec<PathBuf>,
        dest: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty()
            || !self.can_change_episode()
            || self.recovery.open
            || self.export_review.is_some()
            || self.track_settings.is_some()
            || self.ass_source.is_some()
            || self.mux_settings_open
            || self.render_settings_open
            || self.inspector.font.confirming()
        {
            return;
        }
        if files
            .iter()
            .any(|p| matches!(Format::from_path(p), Ok(Format::Project)))
        {
            if files.len() == 1 && matches!(dest, Destination::Canvas) {
                self.confirm_open_path(files[0].clone(), window, cx);
            } else {
                self.report("Drop one project on the main editor to open it.", cx);
            }
            return;
        }
        if matches!(dest, Destination::Tab(_)) && files.len() != 1 {
            self.report(
                "Drop one file to replace media, or drop multiple videos on a folder.",
                cx,
            );
            return;
        }
        if files.len() == 1
            && Format::from_path(&files[0]).is_ok()
            && matches!(dest, Destination::Canvas | Destination::Tab(_))
        {
            if let Destination::Tab(i) = dest {
                self.switch_episode(i, window, cx);
            }
            self.confirm_open_path(files[0].clone(), window, cx);
            return;
        }
        let remove_unused = cx.global::<Settings>().remove_unused_styles_on_import;
        self.media_job = Some(MediaJob::new("Checking dropped files…"));
        let task = cx.background_spawn(async move {
            pair_files(files)?
                .into_iter()
                .map(|pair| prepare(pair, remove_unused))
                .collect::<Result<Vec<_>>>()
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.media_job = None;
                match result {
                    Ok(tabs) if editor.can_change_episode() => {
                        editor.install_videos(tabs, dest, window, cx)
                    }
                    Ok(_) => editor.report("The editor is busy. Drop the files again.", cx),
                    Err(error) => editor.report(format!("{error:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn install_videos(
        &mut self,
        mut tabs: Vec<Imported>,
        dest: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tabs.is_empty() {
            return;
        }
        self.clear_video_selection();
        self.reset_video_filter(window, cx);
        if let Destination::Tab(index) = dest {
            let video = tabs.remove(0).project;
            if let Some(path) = video.media {
                self.switch_episode(index, window, cx);
                self.load_media(path, true, window, cx);
                self.document.project.fps = video.fps;
                self.episodes.reveal_group();
            }
            return;
        }
        let canvas = matches!(dest, Destination::Canvas);
        let folder = if let Destination::Folder(name) = dest {
            Some(name)
        } else {
            None
        };
        let blank = !self.document.dirty
            && *self.document.project == Project::default()
            && (canvas || !self.episodes.multiple() && self.document.path.is_none());
        // A lone video can complete a subtitle-only tab. A paired import
        // always brings its own track, even when it contains only styles.
        let attach = canvas && tabs.len() == 1 && !tabs[0].has_subtitles;
        let reuse = self.document.project.media.is_none() && (blank || attach);
        let first = if reuse {
            self.episodes.active
        } else {
            self.episodes.others.len() + 1
        };
        let mut warnings = Vec::new();
        for (n, tab) in tabs.drain(..).enumerate() {
            warnings.extend(tab.warnings);
            let current = reuse && n == 0;
            let index = if current {
                first
            } else {
                self.episodes.others.len() + 1
            };
            if let Some(name) = &folder {
                self.episodes.groups.insert(index, name.clone());
                self.episodes.collapsed.remove(name);
            }
            if let Some(title) = tab.title {
                self.episodes.titles.insert(index, title);
            }
            if current {
                let mut project = tab.project;
                let media = project.media.take();
                if tab.has_subtitles {
                    let save_path = self.document.path.clone();
                    self.document.project.media = media.clone();
                    self.install_project(project, None, true, Vec::new(), window, cx);
                    self.document.path = save_path;
                }
                if let Some(path) = media {
                    self.load_media(path, !tab.has_subtitles, window, cx);
                }
            } else {
                let mut episode = Episode::from_project(tab.project);
                episode.fresh_media = !tab.has_subtitles;
                self.episodes.others.push(episode);
            }
        }
        self.episodes.changed();
        if first != self.episodes.active {
            self.switch_episode(first, window, cx);
        }
        if !warnings.is_empty() {
            warnings.sort_unstable();
            warnings.dedup();
            self.status(warnings.join(" · "), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Episode, Episodes, Pair, pair_files, prepare};
    use std::path::Path;

    #[test]
    fn pairs_subtitles_by_stem_in_natural_order_and_rejects_ambiguous_batches() {
        let pair = |names: &[&str]| pair_files(names.iter().map(Into::into).collect());
        let pairs = pair(&["10.mkv", "2.mkv", "2.ru.ass", "10.srt", "1.mkv"]).unwrap();
        assert_eq!(pairs[0].video.as_deref(), Some(Path::new("1.mkv")));
        assert!(pairs[0].subtitles.is_none());
        assert_eq!(pairs[1].subtitles.as_deref(), Some(Path::new("2.ru.ass")));
        assert_eq!(pairs[2].subtitles.as_deref(), Some(Path::new("10.srt")));
        assert!(
            pair(&["video.mp4", "different.ass"]).unwrap()[0]
                .subtitles
                .is_some()
        );
        assert!(
            pair(&["a.srt", "b.ass"])
                .unwrap()
                .iter()
                .all(|p| p.video.is_none())
        );
        assert!(pair(&["a.mp4", "b.mp4", "different.ass"]).is_err());
        assert!(pair(&["a.mp4", "a.mkv", "a.srt"]).is_err());
        assert!(pair(&["1.mkv", "1.ass", "1.srt"]).is_err());
    }

    #[test]
    fn subtitle_only_drop_keeps_cues_and_uses_the_filename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Subtitle track.srt");
        std::fs::write(&path, "1\n00:00:00,000 --> 00:00:01,000\nOpening\n").unwrap();
        let tab = prepare(
            Pair {
                video: None,
                subtitles: Some(path),
            },
            false,
        )
        .unwrap();
        assert_eq!(tab.title.as_deref(), Some("Subtitle track"));
        assert!(tab.has_subtitles);
        assert_eq!(tab.project.cues[0].text, "Opening");
        assert!(tab.project.media.is_none());
    }

    #[test]
    fn a_style_only_track_is_still_an_explicit_subtitle_import() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Styles.ass");
        std::fs::write(
            &path,
            concat!(
                "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, Alignment\n",
                "Style: Dialogue,Arial,40,2\n[Events]\n",
            ),
        )
        .unwrap();
        let tab = prepare(
            Pair {
                video: None,
                subtitles: Some(path),
            },
            false,
        )
        .unwrap();
        assert!(tab.has_subtitles);
        assert!(tab.project.cues.is_empty());
        assert!(tab.project.styles.contains_key("Dialogue"));
    }

    #[test]
    fn grouped_drag_keeps_playheads_history_and_titles_with_their_tabs() {
        let mut tabs = Episodes::default();
        for i in 1..5 {
            let mut tab = Episode::default();
            tab.playback.time = i as f64;
            tab.document.project.add(1., 2., format!("Cue {i}"));
            tab.document.commit_edit();
            tabs.others.push(tab);
            tabs.titles.insert(i, format!("Tab {i}"));
        }
        let mut first = Episode::default();
        first.playback.time = 0.;
        let _active = tabs.exchange(3, first);
        tabs.assign_group(&[0, 1].into(), Some("Review"));
        tabs.assign_group(&[2, 3, 4].into(), Some("Done"));
        let old = tabs.snapshot().unwrap();
        tabs.move_before(&[2, 3].into(), 1);
        assert_eq!(old.active, 3);
        assert_eq!(tabs.active, 2);
        assert_eq!(tabs.titles[&2], "Tab 3");
        assert_eq!(tabs.titles[&1], "Tab 2");
        assert_eq!(tabs.groups[&2], "Review");
        assert_eq!(tabs.groups[&4], "Done");
        assert_eq!(tabs.others[2].playback.time, 1.);
        assert!(tabs.others[2].document.restore(false).is_some());
        assert!(tabs.others[2].document.project.cues.is_empty());
        assert_eq!(tabs.snapshot().unwrap().active, 2);
    }
}
