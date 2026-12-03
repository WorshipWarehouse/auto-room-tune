//! The console routing a measurement was captured through.
//!
//! A correction is only valid for the FX slot, destination and insert point
//! that produced the measurement. Keeping those values together makes that
//! invariant explicit and testable instead of scattering three option fields
//! through the application state.

use wing_controller::{Destination, InsertPoint};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MeasurementBinding {
    pub(crate) slot: Option<u8>,
    pub(crate) destination: Option<Destination>,
    pub(crate) point: Option<InsertPoint>,
}

impl MeasurementBinding {
    pub(crate) fn new(slot: u8, destination: Destination, point: InsertPoint) -> Self {
        Self {
            slot: Some(slot),
            destination: Some(destination),
            point: Some(point),
        }
    }

    pub(crate) fn from_saved(
        slot: Option<u8>,
        destination: Option<Destination>,
        point: Option<InsertPoint>,
    ) -> Self {
        Self {
            slot,
            destination,
            point,
        }
    }

    /// A measurement can only be used while the current console selection
    /// still names the exact signal path it was captured through. Records
    /// written before routing was tracked have no point and therefore fail
    /// closed.
    pub(crate) fn matches(
        &self,
        slot: Option<u8>,
        destination: Option<Destination>,
        point: InsertPoint,
    ) -> bool {
        self.slot == slot && self.destination == destination && self.point == Some(point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wing_controller::StripKind;

    fn binding() -> MeasurementBinding {
        MeasurementBinding::new(2, Destination::new(StripKind::Bus, 3), InsertPoint::Post)
    }

    #[test]
    fn matches_the_same_fx_slot_destination_and_insert_point() {
        let binding = binding();
        assert!(binding.matches(
            Some(2),
            Some(Destination::new(StripKind::Bus, 3)),
            InsertPoint::Post
        ));
    }

    #[test]
    fn rejects_a_different_fx_slot() {
        let binding = binding();
        assert!(!binding.matches(
            Some(1),
            Some(Destination::new(StripKind::Bus, 3)),
            InsertPoint::Post
        ));
    }

    #[test]
    fn rejects_a_different_destination() {
        let binding = binding();
        assert!(!binding.matches(
            Some(2),
            Some(Destination::new(StripKind::Main, 1)),
            InsertPoint::Post
        ));
    }

    #[test]
    fn rejects_a_different_insert_point() {
        let binding = binding();
        assert!(!binding.matches(
            Some(2),
            Some(Destination::new(StripKind::Bus, 3)),
            InsertPoint::Pre
        ));
    }

    #[test]
    fn rejects_measurements_without_recorded_routing() {
        let legacy = MeasurementBinding::from_saved(None, None, None);
        assert!(!legacy.matches(
            Some(2),
            Some(Destination::new(StripKind::Bus, 3)),
            InsertPoint::Post
        ));
    }
}
