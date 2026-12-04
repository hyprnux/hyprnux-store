//! The shared policy vectors, run in this crate's own build (the lock reader
//! as this binary links it, with the test trust of its dev-dependency).
//! The vectors and their runner are the crate's (its `test-data` feature).
//! The fixtures are built under the tests' scratch folder.

use std::path::Path;

pub(crate) use hyprnux_policy::test_data::{vector_runner, VECTORS};

use crate::test_support::Scratch;

#[test]
fn the_policy_vectors_pass_in_this_build() {
    let scratch = Scratch::new("policy-vectors");
    vector_runner::run_all(Path::new(VECTORS), scratch.path());
}
