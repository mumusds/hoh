//! Serde for the width measurement snapshots.
//!
//! These impls live outside `width`. The standalone no_std crate does not mount this file, so its
//! MIR contains no `serialize`/`deserialize` call on a type parameter (T3). `tools/terminal-width`
//! still serializes `Observation`, and the table tests still deserialize one.

use alloc::string::String;
use alloc::vec::Vec;
use serde::de::Deserializer;
use serde::ser::{SerializeStruct, SerializeTuple};
use serde::{Deserialize, Serialize, Serializer};

use crate::classify::{Case, Cell, Observation, Pane, Screen, Stage};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CellMirror(u16, u16, Vec<i64>, bool, bool);

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenMirror {
    cursor: [u16; 2],
    cells: Vec<Cell>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PaneMirror {
    origin: [u16; 2],
    cursor: [u16; 2],
    rows: Vec<Vec<i64>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StageMirror {
    outer: Screen,
    #[serde(default)]
    live: Live,
    pane: Option<Pane>,
    dsr: Option<[u16; 2]>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseMirror {
    start: [u16; 2],
    copies: u16,
    before_ruler: Stage,
    after_ruler: Stage,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservationMirror {
    cells: Option<u16>,
    unsafe_reasons: Vec<String>,
    cases: Vec<Case>,
}

/// The field `live`: a screen or not there; `null` is no second spelling of that.
#[derive(Debug, Default, Serialize)]
struct Live(Option<Screen>);

impl<'de> Deserialize<'de> for Live {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Live(Some(Screen::deserialize(deserializer)?)))
    }
}

impl Serialize for Cell {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(5)?;
        tuple.serialize_element(&self.0)?;
        tuple.serialize_element(&self.1)?;
        tuple.serialize_element(&self.2)?;
        tuple.serialize_element(&self.3)?;
        tuple.serialize_element(&self.4)?;
        tuple.end()
    }
}

impl<'de> Deserialize<'de> for Cell {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let cell = CellMirror::deserialize(deserializer)?;
        Ok(Cell(cell.0, cell.1, cell.2, cell.3, cell.4))
    }
}

impl Serialize for Screen {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("Screen", 2)?;
        state.serialize_field("cursor", &self.cursor)?;
        state.serialize_field("cells", &self.cells)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for Screen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let screen = ScreenMirror::deserialize(deserializer)?;
        Ok(Screen {
            cursor: screen.cursor,
            cells: screen.cells,
        })
    }
}

impl Serialize for Pane {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("Pane", 3)?;
        state.serialize_field("origin", &self.origin)?;
        state.serialize_field("cursor", &self.cursor)?;
        state.serialize_field("rows", &self.rows)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for Pane {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let pane = PaneMirror::deserialize(deserializer)?;
        Ok(Pane {
            origin: pane.origin,
            cursor: pane.cursor,
            rows: pane.rows,
        })
    }
}

impl Serialize for Stage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = 3 + usize::from(self.live.is_some());
        let mut state = serializer.serialize_struct("Stage", fields)?;
        state.serialize_field("outer", &self.outer)?;
        match &self.live {
            Some(live) => state.serialize_field("live", live)?,
            None => state.skip_field("live")?,
        }
        state.serialize_field("pane", &self.pane)?;
        state.serialize_field("dsr", &self.dsr)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for Stage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let stage = StageMirror::deserialize(deserializer)?;
        Ok(Stage {
            outer: stage.outer,
            live: stage.live.0,
            pane: stage.pane,
            dsr: stage.dsr,
        })
    }
}

impl Serialize for Case {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("Case", 4)?;
        state.serialize_field("start", &self.start)?;
        state.serialize_field("copies", &self.copies)?;
        state.serialize_field("before_ruler", &self.before_ruler)?;
        state.serialize_field("after_ruler", &self.after_ruler)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for Case {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let case = CaseMirror::deserialize(deserializer)?;
        Ok(Case {
            start: case.start,
            copies: case.copies,
            before_ruler: case.before_ruler,
            after_ruler: case.after_ruler,
        })
    }
}

impl Serialize for Observation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("Observation", 3)?;
        state.serialize_field("cells", &self.cells)?;
        state.serialize_field("unsafe_reasons", &self.unsafe_reasons)?;
        state.serialize_field("cases", &self.cases)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for Observation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let observation = ObservationMirror::deserialize(deserializer)?;
        Ok(Observation {
            cells: observation.cells,
            unsafe_reasons: observation.unsafe_reasons,
            cases: observation.cases,
        })
    }
}
