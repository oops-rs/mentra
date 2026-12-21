//! One checkpoint per writer. A child links its turn before it can spend,
//! then commits its own usage with its own transcript. A parent query folds
//! those durable sources, never an event relay or a second post-commit write.

use std::sync::{Arc, Weak, atomic::AtomicU64};

use super::{RunOptions, RuntimeError, RuntimeHandle, RuntimeStore};
use crate::TurnId;

struct ParentTurn {
    id: TurnId,
    store: Weak<dyn RuntimeStore>,
    tokens: Weak<AtomicU64>,
}

impl RuntimeHandle {
    /// The marker travels down the same run-local path as child options.
    /// Neither an unrelated store nor a new token counter joins the turn.
    pub(crate) fn enter_turn(
        &self,
        options: &mut RunOptions,
        id: &TurnId,
    ) -> Result<(), RuntimeError> {
        let store = &self.persistence.store;
        let tokens = Arc::downgrade(&options.token_usage);
        let scope = Arc::downgrade(store);
        if let Some(parent) = options.locals.get::<ParentTurn>()
            && parent.tokens.ptr_eq(&tokens)
            && parent.store.ptr_eq(&scope)
            && parent.id != *id
        {
            self.store().link_turn(&parent.id, id)?;
        }
        options.locals = std::mem::take(&mut options.locals).with(ParentTurn {
            id: id.clone(),
            store: scope,
            tokens,
        });
        Ok(())
    }

    pub(crate) fn reader(&self) -> super::StoreReader<'_> {
        super::StoreReader::new(self.persistence.store.as_ref())
    }
}
