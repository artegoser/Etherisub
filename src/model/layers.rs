use std::collections::{BTreeMap, BTreeSet, HashSet};

use anyhow::{Result, ensure};

use super::{Cue, Project};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CuePlacement {
    pub id: u64,
    pub layer: i32,
    pub start: f64,
    pub end: f64,
}

impl Project {
    /// Topmost compositing layer first, with empty layers still available.
    pub fn layer_ids(&self) -> Vec<i32> {
        let unique: BTreeSet<_> = self
            .cues
            .iter()
            .map(|cue| cue.layer)
            .chain(self.layers.keys().copied())
            .collect();
        let mut ids: Vec<_> = unique.into_iter().rev().collect();
        if ids.is_empty() {
            ids.push(0);
        }
        ids
    }

    pub fn layer_label(&self, layer: i32) -> String {
        self.layers
            .get(&layer)
            .filter(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Layer {layer}"))
    }

    pub fn layer_is_empty(&self, layer: i32) -> bool {
        !self.cues.iter().any(|cue| cue.layer == layer)
    }

    pub fn next_outer_layer(&self, above: bool) -> Option<i32> {
        let ids = self.layer_ids();
        if above {
            ids.first()?.checked_add(1)
        } else {
            ids.last()?.checked_sub(1)
        }
    }

    pub fn add_layer_cue(
        &mut self,
        start: f64,
        end: f64,
        text: impl Into<String>,
        preferred: i32,
    ) -> u64 {
        let occupied = self
            .cues
            .iter()
            .filter(|cue| cue.start < end && start < cue.end)
            .map(|cue| cue.layer)
            .collect();
        let layer = first_free(preferred, &occupied);
        let id = self.add(start, end, text);
        self.cues.last_mut().expect("new cue").layer = layer;
        id
    }

    pub fn can_place_cue(&self, id: u64, layer: i32, start: f64, end: f64) -> bool {
        !self
            .cues
            .iter()
            .any(|cue| cue.id != id && cue.layer == layer && cue.start < end && start < cue.end)
    }

    pub fn cue_layer_swap(&self, id: u64, layer: i32, start: f64, end: f64) -> Option<u64> {
        let source = self.cues.iter().find(|cue| cue.id == id)?.layer;
        if source == layer {
            return None;
        }
        let mut collisions = self
            .cues
            .iter()
            .filter(|cue| cue.layer == layer && cue.start < end && start < cue.end);
        let other = collisions.next()?;
        (collisions.next().is_none()
            && !self.cues.iter().any(|cue| {
                cue.id != id
                    && cue.layer == source
                    && cue.start < other.end
                    && other.start < cue.end
            }))
        .then_some(other.id)
    }

    pub fn place_cue(&mut self, id: u64, layer: i32, start: f64, end: f64) -> Result<bool> {
        ensure!(
            start.is_finite() && end.is_finite() && start >= 0.0 && end > start,
            "The cue must end after it starts"
        );
        let Some(index) = self.cues.iter().position(|cue| cue.id == id) else {
            return Ok(false);
        };
        let cue = &self.cues[index];
        if (cue.layer, cue.start, cue.end) == (layer, start, end) {
            return Ok(false);
        }
        let swap = self.cue_layer_swap(id, layer, start, end);
        ensure!(
            swap.is_some() || self.can_place_cue(id, layer, start, end),
            "{} already has a clip at that time",
            self.layer_label(layer)
        );
        let source = cue.layer;
        if source != layer {
            self.layers.entry(source).or_default();
            self.layers.entry(layer).or_default();
        }
        if let Some(other) = self.cues.iter_mut().find(|cue| Some(cue.id) == swap) {
            other.layer = source;
        }
        let cue = &mut self.cues[index];
        (cue.layer, cue.start, cue.end) = (layer, start, end);
        if source != layer {
            self.use_native_layer_order(|cue| cue.id == id || Some(cue.id) == swap);
        }
        Ok(true)
    }

    pub(crate) fn place_cues(&mut self, placements: &[CuePlacement]) -> Result<()> {
        let changes: BTreeMap<_, _> = placements.iter().map(|edit| (edit.id, edit)).collect();
        let mut relayered = BTreeSet::new();
        for edit in placements {
            ensure!(
                edit.start >= 0.0 && edit.end > edit.start && edit.end.is_finite(),
                "Invalid clip timing"
            );
            let cue = self
                .cues
                .iter()
                .find(|cue| cue.id == edit.id)
                .ok_or_else(|| anyhow::anyhow!("A selected clip disappeared"))?;
            if edit.layer != cue.layer {
                relayered.insert(edit.id);
            }
            for other in self.cues.iter().filter(|other| other.id != edit.id) {
                let (layer, start, end) = changes
                    .get(&other.id)
                    .map_or((other.layer, other.start, other.end), |other| {
                        (other.layer, other.start, other.end)
                    });
                ensure!(
                    edit.layer != layer || edit.start >= end - 1e-8 || start >= edit.end - 1e-8,
                    "{} already has a clip at that time",
                    self.layer_label(edit.layer),
                );
            }
        }
        for cue in &mut self.cues {
            if let Some(edit) = changes.get(&cue.id) {
                if cue.layer != edit.layer {
                    self.layers.entry(cue.layer).or_default();
                    self.layers.entry(edit.layer).or_default();
                }
                (cue.layer, cue.start, cue.end) = (edit.layer, edit.start, edit.end);
            }
        }
        if !relayered.is_empty() {
            self.use_native_layer_order(|cue| relayered.contains(&cue.id));
        }
        Ok(())
    }

    pub fn move_layer(&mut self, from: i32, to: i32) -> bool {
        let ids = self.layer_ids();
        let Some(from_index) = ids.iter().position(|&id| id == from) else {
            return false;
        };
        let Some(to_index) = ids.iter().position(|&id| id == to) else {
            return false;
        };
        if from_index == to_index {
            return false;
        }
        let mut order = ids.clone();
        order.remove(from_index);
        order.insert(to_index, from);
        let mapping: BTreeMap<_, _> = order
            .into_iter()
            .zip(ids)
            .filter(|(old, new)| old != new)
            .collect();
        let names: Vec<_> = mapping
            .iter()
            .map(|(&old, &new)| (new, self.layers.remove(&old).unwrap_or_default()))
            .collect();
        self.layers.extend(names);
        for cue in &mut self.cues {
            if let Some(&layer) = mapping.get(&cue.layer) {
                cue.layer = layer;
            }
        }
        self.use_native_layer_order(|cue| mapping.contains_key(&cue.layer));
        true
    }

    fn use_native_layer_order(&mut self, changed: impl Fn(&Cue) -> bool) {
        if self.cues.iter().all(|cue| cue.compositing_order.is_none()) {
            return;
        }
        // Keep authored compositing in untouched parts of a legacy project.
        // Overlapping groups that the user re-layers follow the editor order.
        let mut ordered: Vec<_> = self.cues.iter_mut().collect();
        ordered.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
        let mut start = 0;
        let mut end = f64::NEG_INFINITY;
        let mut affected = false;
        for index in 0..ordered.len() {
            if ordered[index].start >= end {
                if affected {
                    for cue in &mut ordered[start..index] {
                        cue.compositing_order = None;
                    }
                }
                (start, end, affected) = (index, f64::NEG_INFINITY, false);
            }
            end = end.max(ordered[index].end);
            affected |= changed(ordered[index]);
        }
        if affected {
            for cue in &mut ordered[start..] {
                cue.compositing_order = None;
            }
        }
    }

    /// Give legacy overlaps their own rows without changing imported compositing.
    pub fn separate_layer_overlaps(&mut self) {
        let mut groups: BTreeMap<_, Vec<(f64, Vec<usize>)>> = self
            .layers
            .keys()
            .map(|&layer| (layer, vec![(0.0, Vec::new())]))
            .collect();
        let mut ordered: Vec<_> = (0..self.cues.len()).collect();
        ordered.sort_unstable_by(|&a, &b| {
            let (a, b) = (&self.cues[a], &self.cues[b]);
            a.start.total_cmp(&b.start).then_with(|| a.id.cmp(&b.id))
        });
        for index in ordered {
            let cue = &self.cues[index];
            let rows = groups.entry(cue.layer).or_default();
            if let Some((end, indices)) = rows.iter_mut().find(|row| row.0 <= cue.start) {
                *end = cue.end;
                indices.push(index);
            } else {
                rows.push((cue.end, vec![index]));
            }
        }
        if groups.values().all(|rows| rows.len() == 1) {
            return;
        }
        let mut next = i64::from(i32::MIN);
        let total = groups.values().map(Vec::len).sum::<usize>() as i64;
        let mut remaining = total;
        let mut names = BTreeMap::new();
        for (original, rows) in groups {
            // Reserve enough IDs above this group, including for saturated legacy IDs.
            let first = i64::from(original)
                .max(next)
                .min(i64::from(i32::MAX) - remaining + 1);
            remaining -= rows.len() as i64;
            next = first + rows.len() as i64;
            if let Some(name) = self.layers.remove(&original) {
                names.insert(first as i32, name);
            }
            for (offset, (_, indices)) in rows.into_iter().enumerate() {
                let layer = (first + offset as i64) as i32;
                for index in indices {
                    let cue = &mut self.cues[index];
                    let source = cue.render_layer();
                    cue.layer = layer;
                    cue.compositing_order = (source != layer).then_some(source);
                }
            }
        }
        self.layers = names;
    }
}

fn first_free(preferred: i32, occupied: &HashSet<i32>) -> i32 {
    let mut layer = preferred;
    while occupied.contains(&layer) {
        layer = layer.wrapping_add(1);
    }
    layer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_rejects_collisions_and_accepts_touching_boundaries() {
        let mut project = Project::default();
        let first = project.add_layer_cue(1.0, 3.0, "One", 0);
        let second = project.add_layer_cue(2.0, 4.0, "Two", 0);
        assert_eq!(project.layer_ids(), [1, 0]);
        assert!(project.place_cue(second, 0, 3.0, 5.0).unwrap());
        assert!(project.place_cue(first, 0, 1.0, 3.01).is_err());
        assert_eq!((project.cues[0].end, project.cues[1].start), (3.0, 3.0));
    }

    #[test]
    fn cross_layer_placement_swaps_only_the_colliding_clips() {
        let mut project = Project::default();
        project.layers.insert(0, "Bottom".into());
        project.layers.insert(1, "Top".into());
        let first = project.add_layer_cue(1.0, 3.0, "One", 0);
        let second = project.add_layer_cue(2.0, 4.0, "Two", 1);
        project.add_layer_cue(5.0, 7.0, "Later", 1);
        project.cues[1].compositing_order = Some(0);
        assert_eq!(project.cue_layer_swap(first, 1, 1.0, 3.0), Some(second));
        assert!(project.place_cue(first, 1, 1.0, 3.0).unwrap());
        assert_eq!(
            project
                .cues
                .iter()
                .map(|cue| (cue.render_layer(), cue.start, cue.end))
                .collect::<Vec<_>>(),
            [(1, 1.0, 3.0), (0, 2.0, 4.0), (1, 5.0, 7.0)]
        );
        assert_eq!(project.layer_label(0), "Bottom");
        assert_eq!(project.layer_label(1), "Top");
    }

    #[test]
    fn swap_rejects_source_or_destination_collisions_without_mutating() {
        let mut project = Project::default();
        let first = project.add_layer_cue(1.0, 3.0, "One", 0);
        project.add_layer_cue(2.0, 4.0, "Two", 1);
        project.add_layer_cue(3.0, 5.0, "Blocks displaced cue", 0);
        let original = project.clone();
        assert!(project.place_cue(first, 1, 1.0, 3.0).is_err());
        assert_eq!(project, original);

        project.cues.pop();
        project.add_layer_cue(4.0, 5.0, "Second destination clip", 1);
        let original = project.clone();
        assert!(project.place_cue(first, 1, 3.0, 5.0).is_err());
        assert_eq!(project, original);
    }

    #[test]
    fn layer_reorder_rotates_names_and_contents_together() {
        let mut project = Project::default();
        for (layer, name) in [(0, "Bottom"), (4, "Middle"), (9, "Top")] {
            project.layers.insert(layer, name.into());
            project.add_layer_cue(1.0, 3.0, name, layer);
        }
        assert!(project.move_layer(0, 9));
        assert_eq!(project.layer_ids(), [9, 4, 0]);
        for (cue, layer) in project.cues.iter().zip([9, 0, 4]) {
            assert_eq!(cue.layer, layer);
            assert_eq!(project.layer_label(layer), cue.text);
            assert_eq!(cue.render_layer(), layer);
        }
    }

    #[test]
    fn legacy_layers_have_no_row_limit_and_keep_compositing_orders() {
        let mut project = Project::default();
        for _ in 0..6 {
            project.add(1.0, 4.0, "Overlap");
            project.cues.last_mut().unwrap().layer = i32::MAX;
        }
        let adjacent = project.add(4.0, 5.0, "Adjacent");
        project.cues.last_mut().unwrap().layer = i32::MAX;
        project.separate_layer_overlaps();
        assert_eq!(project.layer_ids().len(), 6);
        for cue in &project.cues {
            assert_eq!(cue.render_layer(), i32::MAX);
            assert!(project.can_place_cue(cue.id, cue.layer, cue.start, cue.end));
        }
        assert_eq!(project.cues.last().unwrap().id, adjacent);
        assert_eq!(project.cues[0].layer, project.cues.last().unwrap().layer);
        let separated = project.clone();
        project.separate_layer_overlaps();
        assert_eq!(project, separated);
    }
}
