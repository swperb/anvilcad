//! Changing a model dimension's value from the drawing, which changes the part (see
//! `docs/re/drawings.md`, "Changing a model dimension from the drawing").
//!
//! The change is made on a copy of the part document in the configuration the drawing
//! shows, checked by rebuilding, and handed back for the caller to save; nothing is
//! changed when the part would no longer rebuild.

use crate::dims::{DimSource, ModelItem};
use crate::{PartError, part_bodies};
use anvil_model::{DimSlot, Document, FeatureKind};

/// The configured slot a feature-level model dimension is.
fn slot(item: &ModelItem) -> Option<DimSlot> {
    match item {
        ModelItem::Sketch { .. } => None,
        ModelItem::Depth => Some(DimSlot::Depth),
        ModelItem::Radius => Some(DimSlot::Radius),
        ModelItem::Chamfer => Some(DimSlot::Distance),
        ModelItem::Angle => Some(DimSlot::Angle),
    }
}

/// Reads a value typed for a dimension: a number, or arithmetic on numbers such as
/// `20+2.5` or `90/4`. Variables are not taken; a dimension set by an expression is
/// changed in the part.
pub fn parse_value(text: &str) -> Result<f64, PartError> {
    let t = text.trim().trim_end_matches("mm").trim_end_matches('\u{b0}').trim();
    if t.is_empty() {
        return Err(PartError("type a value".into()));
    }
    match anvil_model::equations::eval(t, &|_| None) {
        Ok(v) if v.is_finite() => Ok(v),
        Ok(_) => Err(PartError(format!("\"{}\" is not a number", text.trim()))),
        Err(anvil_model::equations::EvalError::UnknownVariable(v)) => Err(PartError(format!(
            "\"{v}\" is not a number; to drive this dimension by a variable, set it in the part"
        ))),
        Err(_) => Err(PartError(format!("\"{}\" is not a number", text.trim()))),
    }
}

/// Sets the model dimension `source` to `value` in `doc`, in `configuration` (the part's
/// active one when `None`), and returns the changed part, rebuilt in its own active
/// configuration and ready to save. Refuses a reference dimension, a dimension set by an
/// expression, a value out of range, and a value the part cannot rebuild with.
pub fn set_model_dimension(
    doc: &Document,
    configuration: Option<&str>,
    source: &DimSource,
    value: f64,
) -> Result<Document, PartError> {
    let DimSource::Model { feature, item } = source else {
        return Err(PartError(
            "a reference dimension measures the views and cannot be changed; change the part instead".into(),
        ));
    };
    if !(value.is_finite() && value > 0.0) {
        return Err(PartError("the value must be more than 0".into()));
    }
    let mut doc = doc.clone();
    doc.normalize_configurations();
    let home = doc.active_configuration;
    if let Some(name) = configuration {
        let Some(id) = doc.configuration_by_name(name).map(|c| c.id) else {
            return Err(PartError(format!(
                "the part has no configuration \"{name}\"; choose another configuration for the drawing"
            )));
        };
        if id != home {
            doc.activate_configuration(id).map_err(|e| PartError(format!("cannot show \"{name}\": {e}")))?;
        }
    }
    let before = doc.clone().rebuild();
    let name = doc.feature(*feature).map(|f| f.name.clone()).unwrap_or_default();
    let gone = || {
        PartError(format!(
            "that dimension is no longer in the part ({name} changed); delete it from the drawing"
        ))
    };
    let f = doc.feature_mut(*feature).ok_or_else(gone)?;
    match (item, &mut f.kind) {
        (ModelItem::Sketch { constraint, kind }, FeatureKind::Sketch(sf)) => {
            if let Some(d) = sf.driven.iter().find(|d| d.constraint == *constraint) {
                return Err(PartError(format!(
                    "this dimension is set by the equation {}; change the equation in the part",
                    d.expr.trim()
                )));
            }
            let c = sf.sketch.constraints.get_mut(*constraint).ok_or_else(gone)?;
            if c.label() != kind || !c.is_dimension() {
                return Err(gone());
            }
            if matches!(c, anvil_sketch::Constraint::RayAngle { .. } | anvil_sketch::Constraint::Angle { .. })
                && value >= 360.0
            {
                return Err(PartError("an angle must be less than 360 degrees".into()));
            }
            c.set_value(value);
        }
        (item, kind) => {
            let s = slot(item).ok_or_else(gone)?;
            let dim = s.get_mut(kind).ok_or_else(gone)?;
            if let anvil_model::Dim::Expr(e) = dim {
                return Err(PartError(format!(
                    "this dimension is set by the expression {}; change it in the part",
                    e.trim()
                )));
            }
            if s == DimSlot::Angle && value > 360.0 {
                return Err(PartError("a revolve turns at most 360 degrees".into()));
            }
            *dim = anvil_model::Dim::Value(value);
        }
    }
    // The tree holds the configuration shown, so a configured value changes in that
    // configuration only and an unconfigured one in all of them.
    doc.capture_configuration();
    let after = doc.rebuild();
    let broken = after.errors.iter().find(|(id, _)| !before.errors.contains_key(id));
    if let Some((_, e)) = broken {
        return Err(PartError(format!(
            "{} would fail with that value: {}. {}",
            e.feature, e.cause, e.suggestion
        )));
    }
    part_bodies(&after)
        .map_err(|e| PartError(format!("the part would not be exact with that value: {e}")))?;
    if doc.active_configuration != home {
        doc.activate_configuration(home)
            .map_err(|e| PartError(format!("cannot go back to the part's configuration: {e}")))?;
        doc.rebuild();
    }
    Ok(doc)
}
