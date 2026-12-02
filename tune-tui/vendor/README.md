# Delivery Ring viewer dependencies

`bpm-registry` is the registry crate from BPM Hub revision
`d76b5d1376dc5275d26ff6d1a5444c5e9be37a8b`. Its standalone manifest makes the
upstream workspace's Rust edition, minimum Rust version, and
`MIT OR Apache-2.0` license declaration explicit.

`tui-kit` contains the terminal, graphics, theme, PV Access, and test crates
from revision `4931665d303bcea0e58789341ff0507a39002fb0`, the revision pinned
by that BPM Hub checkout. The nested workspace lists the included crates and
retains their upstream dependency versions. Kit source and bundled assets
are unchanged.

The kit includes its GPL-3.0-or-later license. The `tui-core`, `epics-client`,
`pv-registry`, and `test-support` package manifests declare
`MIT OR Apache-2.0`. The bundled `pvxs-sys` source retains its MPL-2.0
license, and the rendering font retains its DejaVu notice.
