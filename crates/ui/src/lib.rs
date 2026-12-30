//! The parts of a user interface our own programs need, and nothing else. Memory comes first: fonts are mapped by
//! the system's libraries, glyphs live in one small atlas, and nothing off screen is kept.

pub use qingqi_core::*;

qingqi_core::tests_in_chinese!();

pub mod area;
pub mod bar;
pub mod edit;
pub mod el;
pub mod design;
pub mod fade;
pub mod font;
pub mod gpu;
pub mod hint;
pub mod keys;
pub mod paint;
pub mod screens;
pub mod scroll;
pub mod way;
pub mod widgets;
pub mod window;
