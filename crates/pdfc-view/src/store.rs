//! Things kept between the pages of a document.
use crate::func::Function;
use crate::obj::Dict;
use crate::sync::lock;
use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

/// Functions kept at a time.
const FUNCTIONS_MAX: usize = 1 << 16;
/// Objects of other kinds kept at a time.
const OTHERS_MAX: usize = 1 << 12;

type Kept = (Arc<Dict>, Arc<dyn Any + Send + Sync>);

/// Loaded objects by the address of their dictionary, which is kept alive so
/// that the address stays its own.
type Functions = HashMap<usize, (Arc<Dict>, Arc<Function>)>;

#[derive(Default)]
pub(crate) struct Stores {
    functions: Mutex<Functions>,
    others: Mutex<HashMap<(usize, u64), Kept>>,
}

impl fmt::Debug for Stores {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stores").finish_non_exhaustive()
    }
}

impl Stores {
    pub(crate) fn function(&self, key: usize) -> Option<Arc<Function>> {
        lock(&self.functions).get(&key).map(|v| v.1.clone())
    }
    pub(crate) fn keep_function(&self, key: usize, dict: Arc<Dict>, f: Arc<Function>) {
        let mut map = lock(&self.functions);
        if map.len() >= FUNCTIONS_MAX {
            map.clear();
        }
        map.insert(key, (dict, f));
    }

    /// Something made from a dictionary, told apart from others made from
    /// the same one by `kind`.
    pub(crate) fn get<T: Send + Sync + 'static>(
        &self,
        dict: &Arc<Dict>,
        kind: u64,
    ) -> Option<Arc<T>> {
        let v = lock(&self.others)
            .get(&(Arc::as_ptr(dict) as usize, kind))?
            .1
            .clone();
        v.downcast().ok()
    }
    pub(crate) fn keep<T: Send + Sync + 'static>(
        &self,
        dict: &Arc<Dict>,
        kind: u64,
        value: Arc<T>,
    ) {
        let mut map = lock(&self.others);
        if map.len() >= OTHERS_MAX {
            map.clear();
        }
        map.insert((Arc::as_ptr(dict) as usize, kind), (dict.clone(), value));
    }
}
