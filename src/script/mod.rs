//! A line made into what a voice says (`docs/voice-plan.md`): its markup unfolded into a script, its figures said
//! by rule, its names said by the voice name table, and the spans a Korean voice has no settled reading for
//! marked. Everything here is mechanical; no model is asked.

pub mod convert;
pub mod dropped;
pub mod figures;
pub mod numbers;
pub mod reading;
pub mod sentences;
pub mod spoken;
pub mod unconverted;
pub mod words;
