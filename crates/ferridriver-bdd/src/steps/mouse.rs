//! Mouse-specific step definitions: click at coordinates, move, scroll wheel, drag.

use crate::step::StepError;
use ferridriver_bdd_macros::when;

#[when("I click at position {int},{int}")]
async fn click_at_position(world: &mut BrowserWorld, x: i64, y: i64) {
  world
    .page()?
    .mouse()
    .click(super::pixels(x)?, super::pixels(y)?)
    .await
    .map_err(|e| StepError::wrap(format!("click at ({x},{y})"), &e))?;
}

#[when("I move mouse to {int},{int}")]
async fn move_mouse(world: &mut BrowserWorld, x: i64, y: i64) {
  world
    .page()?
    .mouse()
    .move_to(super::pixels(x)?, super::pixels(y)?)
    .await
    .map_err(|e| StepError::wrap(format!("move mouse to ({x},{y})"), &e))?;
}

#[when("I scroll mouse wheel down {int}")]
async fn scroll_wheel_down(world: &mut BrowserWorld, delta: i64) {
  world
    .page()?
    .mouse()
    .wheel(0.0, super::pixels(delta)?)
    .await
    .map_err(|e| StepError::wrap(format!("scroll wheel down {delta}"), &e))?;
}

#[when("I scroll mouse wheel up {int}")]
async fn scroll_wheel_up(world: &mut BrowserWorld, delta: i64) {
  world
    .page()?
    .mouse()
    .wheel(0.0, -super::pixels(delta)?)
    .await
    .map_err(|e| StepError::wrap(format!("scroll wheel up {delta}"), &e))?;
}

#[when("I drag from {int},{int} to {int},{int}")]
async fn drag_coordinates(world: &mut BrowserWorld, x1: i64, y1: i64, x2: i64, y2: i64) {
  let mouse = world.page()?.mouse();
  mouse
    .move_to(super::pixels(x1)?, super::pixels(y1)?)
    .await
    .map_err(|e| StepError::wrap(format!("move to ({x1},{y1})"), &e))?;
  mouse
    .down()
    .await
    .map_err(|e| StepError::wrap(format!("mouse down at ({x1},{y1})"), &e))?;
  mouse
    .move_to(super::pixels(x2)?, super::pixels(y2)?)
    .steps(10u32)
    .await
    .map_err(|e| StepError::wrap(format!("move to ({x2},{y2})"), &e))?;
  mouse
    .up()
    .await
    .map_err(|e| StepError::wrap(format!("mouse up at ({x2},{y2})"), &e))?;
}
