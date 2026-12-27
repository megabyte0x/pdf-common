//! Run the engine fixtures against their references without timing them.
#![allow(missing_docs, clippy::expect_used)]

#[path = "../benches/engines/bilevel.rs"]
mod bilevel;
#[path = "../benches/engines/color.rs"]
mod color;
#[path = "../benches/engines/jpx.rs"]
mod jpx;
#[path = "../benches/engines/shape.rs"]
mod shape;

#[test]
fn bilevel() {
    bilevel::run(&mut None);
}

#[test]
fn color() {
    color::run(&mut None);
}

#[test]
fn jpx() {
    jpx::run(&mut None);
}

#[test]
fn shape() {
    shape::run(&mut None);
}
