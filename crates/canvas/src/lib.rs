//! # The virtual canvas
//!
//! A canvas is a plane of unbounded size that exists only as coordinates. Physical things are *placed* in it:
//! an [`Object`] (a keyboard, a strip, a lamp, a whole PC case) has [`Zone`]s (a row of LEDs, a grid, a ring), each
//! with its own geometry, and objects and zones can be moved, rotated, scaled and flipped. Nothing is ever
//! rendered to a bitmap: an effect is evaluated **only at the positions where an LED actually sits**. A
//! [`SamplePlan`] is the flat list of those positions (and where each result goes) that an effect runtime consumes.
//!
//! Units are arbitrary canvas units (think centimetres); only relative placement matters. Angles are degrees,
//! counter-clockwise, `y` up.

mod geometry;
mod plan;
mod scene;

pub use geometry::{Rect, Transform};
pub use plan::{SampleInfo, SamplePlan, ZoneRange};
pub use scene::{Canvas, Group, GroupShape, LedRef, Object, Zone, ZoneLayout};
