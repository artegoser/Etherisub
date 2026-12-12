use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::{Deref, DerefMut},
};

use crate::model::{Cue, Project, track_tools::StyleField};

/// Mutations through a cue handle keep stable slots. Unrestricted writes can
/// reorder cues or change shared data, so they invalidate both shortcuts.
#[derive(Default)]
pub(in crate::ui) struct WorkingProject {
    pub(super) data: Project,
    index: OnceCell<HashMap<u64, usize>>,
    touched: BTreeSet<usize>,
    unrestricted: bool,
}

impl Deref for WorkingProject {
    type Target = Project;

    fn deref(&self) -> &Project {
        &self.data
    }
}

impl DerefMut for WorkingProject {
    fn deref_mut(&mut self) -> &mut Project {
        self.unrestricted = true;
        self.invalidate_index();
        &mut self.data
    }
}

impl WorkingProject {
    pub(super) fn has_pending_edits(&self) -> bool {
        self.unrestricted || !self.touched.is_empty()
    }

    pub(super) fn take_edits(&mut self) -> Option<BTreeSet<usize>> {
        let slots = std::mem::take(&mut self.touched);
        (!std::mem::take(&mut self.unrestricted)).then_some(slots)
    }

    pub(super) fn invalidate_index(&mut self) {
        self.index.take();
    }

    pub fn index(&self, id: u64) -> Option<usize> {
        self.index
            .get_or_init(|| {
                self.data
                    .cues
                    .iter()
                    .enumerate()
                    .map(|(i, cue)| (cue.id, i))
                    .collect()
            })
            .get(&id)
            .copied()
    }

    pub fn cue(&self, id: u64) -> Option<&Cue> {
        Some(&self.data.cues[self.index(id)?])
    }

    pub fn at_mut(&mut self, index: usize) -> &mut Cue {
        self.touched.insert(index);
        &mut self.data.cues[index]
    }

    pub fn cue_mut(&mut self, id: u64) -> Option<&mut Cue> {
        Some(self.at_mut(self.index(id)?))
    }

    fn touch_selection(&mut self, ids: &BTreeSet<u64>) {
        for &id in ids {
            if let Some(i) = self.index(id) {
                self.touched.insert(i);
            }
        }
    }

    pub fn place_cue(&mut self, id: u64, layer: i32, start: f64, end: f64) -> anyhow::Result<bool> {
        let Some(index) = self.index(id) else {
            return Ok(false);
        };
        if self.data.cues[index].layer != layer {
            return self.deref_mut().place_cue(id, layer, start, end);
        }
        let changed = self.data.place_cue(id, layer, start, end)?;
        if changed {
            self.touched.insert(index);
        }
        Ok(changed)
    }

    // Timeline drafts edit selected cues in place. A layer change can also
    // reorder other cues and introduce layer names, so keep the entire draft.
    pub fn apply_timeline_scene(&mut self, scene: Project, ids: impl IntoIterator<Item = u64>) {
        let mut slots = Vec::new();
        for id in ids {
            let Some(i) = self.index(id) else { return };
            if scene.cues.get(i).is_none_or(|cue| cue.id != id) {
                return;
            }
            slots.push(i);
        }
        if slots
            .iter()
            .any(|&i| self.data.cues[i].layer != scene.cues[i].layer)
        {
            **self = scene;
        } else {
            for i in slots {
                self.at_mut(i).clone_from(&scene.cues[i]);
            }
        }
    }

    pub fn set_speaker(&mut self, ids: &BTreeSet<u64>, name: &str) -> bool {
        let name = name.trim();
        if !name.is_empty() && !self.data.speakers.contains(name) {
            return self.deref_mut().set_speaker(ids, name);
        }
        self.touch_selection(ids);
        self.data.set_speaker(ids, name)
    }

    pub fn shift_offsets(&mut self, offsets: &BTreeMap<u64, f64>) -> anyhow::Result<usize> {
        for &id in offsets.keys() {
            if let Some(i) = self.index(id) {
                self.touched.insert(i);
            }
        }
        self.data
            .shift_by(|cue| offsets.get(&cue.id).copied().unwrap_or_default())
    }

    pub fn shift_cues(&mut self, ids: &BTreeSet<u64>, delta: f64) -> anyhow::Result<usize> {
        self.touch_selection(ids);
        self.data.shift_cues(ids, delta)
    }

    pub fn assign_style(&mut self, ids: &BTreeSet<u64>, name: Option<&str>) -> bool {
        self.touch_selection(ids);
        self.data.assign_style(ids, name)
    }

    pub fn reset_style_field(&mut self, ids: &BTreeSet<u64>, field: StyleField) {
        self.touch_selection(ids);
        self.data.reset_style_field(ids, field);
    }
}
