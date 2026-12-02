//! What the donut measures from, and the stats against it. A mean
//! reference is taken here, from the orbits the widget shows in this very
//! frame, so its label (`ref: mean of N`) and its band can never be a frame
//! apart, whatever the page computed. No reference, no verdict, and no
//! reference loop: under `RefKind::None` the page's vectors are dropped.

use super::donut::{DonutInput, DonutState};
use bpm_registry::orbit3d::{mean_ref, plane_stats, PlaneStats, RefKind};

/// The input with its mean reference taken over the shown orbits, when
/// `ref_kind` is `Mean`, or with its reference vectors blanked under
/// `RefKind::None` (nothing to draw or scale to); `None` (use the page's
/// input) otherwise.
pub(crate) fn resolve<'a>(st: &DonutState, input: &DonutInput<'a>) -> Option<DonutInput<'a>> {
    let (reference, reference_v, kind) = match input.ref_kind {
        RefKind::Mean(_) => {
            let shown = st.shown(&input.orbits);
            let n = shown.len();
            if n < 2 {
                (vec![], vec![], RefKind::Mean(n))
            } else {
                (
                    mean_ref(&shown, false),
                    mean_ref(&shown, true),
                    RefKind::Mean(n),
                )
            }
        }
        RefKind::None => (vec![], vec![], RefKind::None),
        _ => return None,
    };
    Some(DonutInput {
        orbits: input.orbits.clone(),
        reference,
        reference_v,
        ref_kind: kind,
        ..*input
    })
}

/// A mean of fewer than 2 orbits compares an orbit with itself.
pub(crate) fn usable(kind: &RefKind) -> bool {
    match kind {
        RefKind::None => false,
        RefKind::Mean(n) => *n >= 2,
        _ => true,
    }
}

/// Stats of an already resolved input.
pub(crate) fn plane(st: &DonutState, input: &DonutInput, vertical: bool) -> Option<PlaneStats> {
    if !usable(&input.ref_kind) {
        return None;
    }
    let shown = st.shown(&input.orbits);
    let r = if vertical {
        &input.reference_v
    } else {
        &input.reference
    };
    plane_stats(&shown, r, vertical, st.tol)
}

/// One plane's stats over the shown orbits, exactly as the screen shows them
/// (Copy, Export); `None` when nothing compares or there is no reference.
pub fn stats(st: &DonutState, input: &DonutInput, vertical: bool) -> Option<PlaneStats> {
    match resolve(st, input) {
        Some(r) => plane(st, &r, vertical),
        None => plane(st, input, vertical),
    }
}
