use std::fmt::Debug;

use serde_json::{Map, Value};

use crate::supervisor::Overrides;

pub type Dict = Map<String, Value>;

pub type StoreError = Box<dyn std::error::Error + Send + Sync>;

pub trait Setting: Send + 'static {
    const ENTITY: &'static str;
    type Spec: Clone + Debug + PartialEq + Send + 'static;

    fn desired_settings(overrides: &Overrides) -> Self::Spec;
    fn port(spec: &Self::Spec) -> u16;
    fn apply(current: &Dict, spec: &Self::Spec) -> Dict;
    fn holds(current: &Dict, spec: &Self::Spec) -> bool;
    fn clear(current: &Dict) -> Dict;
    fn clear_leftover(current: &Dict, port: u16) -> Dict;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkService {
    pub id: String,
    pub name: String,
}

pub trait SettingsStore {
    fn services(&self) -> Result<Vec<NetworkService>, StoreError>;
    fn read(&self, entity: &str, id: &str) -> Result<Option<Dict>, StoreError>;
    fn write(&mut self, entity: &str, changes: &[(String, Dict)]) -> Result<(), StoreError>;
}

#[derive(Debug, Clone)]
pub struct MemoryStore {
    service: NetworkService,
    dict: Dict,
}

impl MemoryStore {
    pub fn new(id: impl Into<String>, name: impl Into<String>, initial: Dict) -> Self {
        Self { service: NetworkService { id: id.into(), name: name.into() }, dict: initial }
    }
}

impl SettingsStore for MemoryStore {
    fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
        Ok(vec![self.service.clone()])
    }

    fn read(&self, _: &str, id: &str) -> Result<Option<Dict>, StoreError> {
        Ok((id == self.service.id).then(|| self.dict.clone()))
    }

    fn write(&mut self, _: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
        for (id, dict) in changes {
            if id == &self.service.id {
                self.dict = dict.clone();
            }
        }
        Ok(())
    }
}
