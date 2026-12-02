//! The BPM table: its order (H then V, each in ring order), its filter (plane,
//! houses, name search) and cursor stepping. Rows are ring indices.

use super::{bpm_at, h_indices, house_of_node, plane_of, v_indices, NODES};
use crate::model::Plane;

pub fn table_order() -> Vec<usize> {
    let mut t = h_indices();
    t.extend(v_indices());
    t
}

/// `plane` `None` is both; empty `houses` is every house; `query` is a
/// case-insensitive search on the BPM or its node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub plane: Option<Plane>,
    pub houses: Vec<u32>,
    pub query: String,
}

pub fn matches(i: usize, f: &Filter) -> bool {
    let bpm = bpm_at(i);
    if f.plane.is_some_and(|p| plane_of(bpm) != p) {
        return false;
    }
    if !f.houses.is_empty() && !f.houses.contains(&house_of_node(i / 4)) {
        return false;
    }
    let q = f.query.trim().to_lowercase();
    q.is_empty() || bpm.to_lowercase().contains(&q) || NODES[i / 4].contains(&q)
}

pub fn visible_rows(f: &Filter) -> Vec<usize> {
    table_order()
        .into_iter()
        .filter(|&i| matches(i, f))
        .collect()
}

/// `cursor` moved by `delta` over `rows`, wrapping. A hidden cursor goes to the
/// first row (`delta > 0`) or the last; with nothing shown it stays.
pub fn step_rows(cursor: usize, delta: i32, rows: &[usize]) -> usize {
    if rows.is_empty() {
        return cursor;
    }
    match rows.iter().position(|r| *r == cursor) {
        Some(pos) => {
            let n = rows.len() as i32;
            rows[(pos as i32 + delta).rem_euclid(n) as usize]
        }
        None if delta > 0 => rows[0],
        None => rows[rows.len() - 1],
    }
}

/// `cursor` when shown, else the shown row nearest in ring order (ties toward
/// the lower index).
pub fn snap_rows(cursor: usize, rows: &[usize]) -> usize {
    if rows.is_empty() || rows.contains(&cursor) {
        return cursor;
    }
    let mut best = rows[0];
    for &i in rows {
        let (d, bd) = (i.abs_diff(cursor), best.abs_diff(cursor));
        if d < bd || (d == bd && i < best) {
            best = i;
        }
    }
    best
}

/// Where selecting `node` lands: its first BPM the filter shows.
pub fn first_shown_of_node(node: usize, f: &Filter) -> Option<usize> {
    (0..4).map(|k| node * 4 + k).find(|&i| matches(i, f))
}
