//! # The Spectrify editor
//!
//! A dot-grid canvas to place hardware on. The model (everything but the window) lives in this library and is tested without one:
//! [`camera`] and [`grid`] say where things are on screen, [`edit`] changes the canvas (placing devices, dragging, splitting strips
//! into blocks), [`layers`] assigns effects to zones, and [`workspace`] holds it all together.

pub mod camera;
pub mod settings;
pub mod edit;
pub mod grid;
pub mod layers;
pub mod workspace;
pub mod chrome;
pub mod style;
pub mod app;
pub mod add_device;
pub mod live;
pub mod shaders;
pub mod params_ui;
pub mod layers_panel;
pub mod gpu;
pub mod icons;
pub mod calc;
pub mod highlight;
pub mod rail;
pub mod studio;
pub mod preview;
pub mod settings_screen;
pub mod settings_groups;
pub mod remote_ui;
pub mod startup;
pub mod daemon;
pub mod widgets;
pub mod keymap;
pub mod panel;
pub mod dialog;
