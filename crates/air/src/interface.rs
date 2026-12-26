//! What goes in and out of a shader, from the metadata Metal's compiler leaves.

use crate::module::{Metadata, Module, Origin};
use crate::{Result, error};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    Vertex,
    Fragment,
    Kernel,
}

impl Stage {
    pub fn from_metal(t: u8) -> Option<Self> {
        [Stage::Vertex, Stage::Fragment, Stage::Kernel].get(usize::from(t)).copied()
    }
    fn list(self) -> &'static str {
        match self {
            Stage::Vertex => "air.vertex",
            Stage::Fragment => "air.fragment",
            Stage::Kernel => "air.kernel",
        }
    }
}

/// An argument or a part of the result: its role, the name that joins two stages, and its Metal type.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// Without the `air.` in front: `buffer`, `position`, `render_target`...
    pub role: String,
    /// `user(...)` or `generated(...)`.
    pub link: String,
    pub ty: String,
    /// Slot of Metal; for a colour, the number of the target.
    pub slot: u32,
    pub flat: bool,
    pub linear: bool,
    pub centroid: bool,
}

#[derive(Debug, Default, Clone)]
pub struct Interface {
    /// Index of the function in the module.
    pub function: usize,
    /// In the order of the arguments.
    pub inputs: Vec<Place>,
    pub outputs: Vec<Place>,
}

pub(crate) fn read(m: &Module, stage: Stage) -> Result<Interface> {
    let entry = m.named.get(stage.list()).and_then(|l| l.first()).ok_or_else(|| error!("no {}", stage.list()))?;
    let node = |id: usize| match m.metadata.get(id) {
        Some(Metadata::Node(parts)) => Ok(parts),
        _ => Err(error!("metadata {id} is not a list")),
    };
    let parts = node(*entry)?;
    let part = |i: usize| parts.get(i).copied().flatten().ok_or_else(|| error!("entry point without part {i}"));
    let function = match m.metadata.get(part(0)?) {
        Some(Metadata::Value(v)) => match m.values.get(*v).map(|v| &v.origin) {
            Some(Origin::Function(f)) => *f,
            _ => return Err(error!("the entry point is not a function")),
        },
        _ => return Err(error!("entry point without a function")),
    };
    let places = |list: usize, numbered: bool| -> Result<Vec<Place>> {
        let mut all: Vec<(u32, Place)> = Vec::new();
        for id in node(list)?.iter().flatten() {
            let (index, place) = place(m, node(*id)?, numbered);
            all.push((if numbered { index } else { all.len() as u32 }, place));
        }
        all.sort_by_key(|p| p.0);
        if all.iter().enumerate().any(|(i, p)| p.0 as usize != i) {
            return Err(error!("arguments without a description"));
        }
        Ok(all.into_iter().map(|p| p.1).collect())
    };
    Ok(Interface { function, outputs: places(part(1)?, false)?, inputs: places(part(2)?, true)? })
}

fn place(m: &Module, parts: &[Option<usize>], numbered: bool) -> (u32, Place) {
    let number = |i: usize| match m.metadata.get((*parts.get(i)?)?)? {
        Metadata::Value(v) => match m.values.get(*v)?.origin {
            Origin::Bits(b) => Some(b as u32),
            Origin::Zero => Some(0),
            _ => None,
        },
        _ => None,
    };
    let text = |i: usize| match m.metadata.get(parts.get(i).copied().flatten().unwrap_or(usize::MAX)) {
        Some(Metadata::Text(t)) => t.as_str(),
        _ => "",
    };
    let first = usize::from(numbered);
    let role = text(first).trim_start_matches("air.").to_string();
    let mut p = Place { link: String::new(), ty: String::new(), slot: 0, flat: false, linear: false, centroid: false, role };
    if matches!(p.role.as_str(), "fragment_input" | "vertex_output") {
        p.link = text(first + 1).to_string();
    }
    if p.role == "render_target" {
        p.slot = number(first + 1).unwrap_or(0);
    }
    for i in first + 1..parts.len() {
        match text(i) {
            "air.location_index" => p.slot = number(i + 1).unwrap_or(0),
            "air.arg_type_name" => p.ty = text(i + 1).to_string(),
            "air.flat" => p.flat = true,
            "air.no_perspective" => p.linear = true,
            "air.centroid" => p.centroid = true,
            _ => {}
        }
    }
    (number(0).unwrap_or(0), p)
}
