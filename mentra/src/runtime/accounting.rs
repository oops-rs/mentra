//! One checkpoint per writer. A child links its turn before it can spend,
//! then commits its own usage with its own transcript. A parent query folds
//! those durable sources, never an event relay or a second post-commit write.

use std::{
    collections::HashSet,
    sync::{Arc, Weak, atomic::AtomicU64},
};

use super::{RunOptions, RuntimeError, RuntimeHandle, RuntimeStore};
use crate::{TurnAccounting, TurnId};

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
            store.link_turn(&parent.id, id)?;
        }
        options.locals = std::mem::take(&mut options.locals).with(ParentTurn {
            id: id.clone(),
            store: scope,
            tokens,
        });
        Ok(())
    }

    fn local_accounting(
        &self,
        agent_id: &str,
        id: Option<&TurnId>,
    ) -> Result<Option<TurnAccounting>, RuntimeError> {
        let store = &self.persistence.store;
        let head = store.current_accounting(agent_id)?;
        match id {
            Some(turn) if head.as_ref().map(|record| &record.turn_id) != Some(turn) => {
                store.archived_accounting(turn)
            }
            _ => Ok(head),
        }
    }

    pub(crate) fn read_accounting(
        &self,
        agent_id: &str,
        id: Option<&TurnId>,
    ) -> Result<Option<TurnAccounting>, RuntimeError> {
        let Some(mut total) = self.local_accounting(agent_id, id)? else {
            return Ok(None);
        };
        let store = &self.persistence.store;
        let mut pending = store.delegated_turns(&total.turn_id)?;
        if !pending.is_empty() {
            let mut seen = HashSet::from([total.turn_id.clone()]);
            while let Some(child) = pending.pop() {
                if !seen.insert(child.clone()) {
                    continue;
                }
                let part = self
                    .local_accounting(&child.agent_id, Some(&child))?
                    .ok_or_else(|| {
                        RuntimeError::Store(format!("Missing delegated accounting for {child:?}"))
                    })?;
                total.include_delegated(&part);
                pending.extend(store.delegated_turns(&child)?);
            }
        }
        Ok(Some(total))
    }
}
