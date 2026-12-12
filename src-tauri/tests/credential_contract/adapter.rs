// Connect the real application to an isolated fake store. Never use an OS store.
use super::Platform;

pub struct Harness;

impl Harness {
    pub fn new(_platform: Platform) -> Self {
        unimplemented!("connect the application and fake store")
    }
    pub fn set(&mut self, _field: &str, _value: Option<&str>) -> Result<(), ()> {
        unimplemented!()
    }
    pub fn get(&self, _field: &str) -> Result<Option<String>, ()> {
        unimplemented!()
    }
    pub fn race_new_version_updates(&mut self) -> Result<(), ()> {
        unimplemented!()
    }
    pub fn select_scope(&mut self, _scope: &str) {
        unimplemented!()
    }
    pub fn restart(&mut self) {
        unimplemented!()
    }
    pub fn item_count(&self) -> usize {
        unimplemented!()
    }
    pub fn new_with_legacy_only(_platform: Platform, _field: &str, _value: &str) -> Self {
        unimplemented!()
    }
    pub fn legacy_only_value(&self, _field: &str) -> Option<String> {
        unimplemented!()
    }
    pub fn legacy_accesses(&self) -> usize {
        unimplemented!()
    }
    pub fn set_visible(&mut self, _field: &str, _visible: bool) {
        unimplemented!()
    }
    pub fn set_selected(&mut self, _field: &str, _selected: bool) {
        unimplemented!()
    }
    pub fn set_enabled(&mut self, _field: &str, _enabled: bool) {
        unimplemented!()
    }
    pub fn resolve_for_operation(&mut self, _field: &str, _fallback: &str) -> Result<String, ()> {
        unimplemented!()
    }
    pub fn fallback_uses(&self) -> usize {
        unimplemented!()
    }
    pub fn run_local_operation(&self) -> Result<(), ()> {
        unimplemented!()
    }
    pub fn set_unavailable(&mut self, _unavailable: bool) {
        unimplemented!()
    }
}
