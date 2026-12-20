//! The desktop handlers pass only the caller's input object and Council state.
use super::*;
use crate::state::AppState;

pub fn get_state(st: &AppState, input: Value) -> Result<Value> {
    get(&st.store, &input)
}

pub fn set_state(st: &AppState, input: Value) -> Result<Value> {
    save(&st.store, &input)?;
    get_state(st, input)
}

pub fn preview_state(st: &AppState, input: Value) -> Result<Value> {
    preview(&st.store, &st.settings(), &input)
}
