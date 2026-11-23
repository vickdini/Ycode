//! Array allocation and access, Collection conformances, and Hashable, Equatable, and RawRepresentable support.

use super::{Outcome, SwiftCall, SwiftData, SwiftState};

#[derive(Default)]
pub struct State {}

pub fn install(_state: &mut SwiftState, _data: &mut SwiftData) {}

pub fn call(_state: &mut SwiftState, _call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    None
}
