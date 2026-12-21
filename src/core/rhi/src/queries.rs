//! Query pools, timestamps, occlusion/statistics queries, and debug labels.

use crate::commands::{check_recording_thread, encoder_name};
use crate::device::Device;
use crate::error::RhiError;
use crate::handles::{CommandListHandle, QueryPoolHandle};
use crate::state::{CommandListResource, DeviceState, OpenEncoder, QueryPoolResource};
use crate::sync::PipelineStage;
use crate::types::{CommandListState, QueryPoolDesc, QueryType, RecordedCommand};

impl Device {
    pub fn create_query_pool(&self, desc: QueryPoolDesc) -> Result<QueryPoolHandle, RhiError> {
        if desc.count == 0 {
            return Err(RhiError::InvalidArgument(
                "query pool count must be greater than zero".to_string(),
            ));
        }
        if desc.count > 1_000_000 {
            return Err(RhiError::InvalidArgument(format!(
                "query pool count {} exceeds the null backend validation limit 1000000",
                desc.count
            )));
        }
        match desc.query_type {
            QueryType::PipelineStatistics if desc.pipeline_statistics.is_empty() => {
                return Err(RhiError::InvalidArgument(
                    "pipeline statistics query pool requires at least one statistic flag"
                        .to_string(),
                ));
            }
            QueryType::PipelineStatistics => {}
            _ if !desc.pipeline_statistics.is_empty() => {
                return Err(RhiError::InvalidArgument(
                    "pipeline statistics flags are only valid for PipelineStatistics query pools"
                        .to_string(),
                ));
            }
            _ => {}
        }
        if desc.query_type == QueryType::PipelineStatistics
            && !self.caps().features.pipeline_statistics_queries
        {
            return Err(RhiError::UnsupportedFeature {
                feature: "pipeline statistics queries",
            });
        }
        let handle = {
            let mut state = self.lock_state();
            state.query_pools.insert(QueryPoolResource {
                desc,
                results: vec![None; desc.count as usize],
                statistic_results: vec![None; desc.count as usize],
                next_timestamp: 1,
            })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_query_pool(handle, &desc)
        {
            self.lock_state().query_pools.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_query_pool(&self, handle: QueryPoolHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state.command_lists.values().any(|list| {
                matches!(
                    list.state,
                    CommandListState::Recording | CommandListState::Executable
                ) && list
                    .commands
                    .iter()
                    .any(|command| command_query_pool(command) == Some(handle))
            }) {
                return Err(RhiError::ResourceInUse(
                    "query pool is still referenced by unfinished command lists",
                ));
            }
            state
                .query_pools
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("query pool"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_query_pool(handle)
        {
            self.lock_state().query_pools.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn query_pool_desc(&self, handle: QueryPoolHandle) -> Result<QueryPoolDesc, RhiError> {
        let state = self.lock_state();
        state
            .query_pools
            .get(handle)
            .map(|pool| pool.desc)
            .ok_or(RhiError::InvalidHandle("query pool"))
    }

    /// Read query results; `None` entries are not yet available.
    pub fn query_pool_results(
        &self,
        handle: QueryPoolHandle,
        first_query: u32,
        count: u32,
    ) -> Result<Vec<Option<u64>>, RhiError> {
        let fallback = {
            let state = self.lock_state();
            let pool = state
                .query_pools
                .get(handle)
                .ok_or(RhiError::InvalidHandle("query pool"))?;
            validate_query_range(pool, first_query, count)?;
            if pool.desc.query_type == QueryType::PipelineStatistics {
                return Err(RhiError::InvalidArgument(
                    "pipeline statistics query pools require query_pool_statistics_results"
                        .to_string(),
                ));
            }
            let start = first_query as usize;
            pool.results[start..start + count as usize].to_vec()
        };
        if let Some(backend) = &self.backend_device
            && let Some(results) = backend.query_pool_results(handle, first_query, count)?
        {
            return Ok(results);
        }
        Ok(fallback)
    }

    /// Read pipeline statistics multi-counter results; `None` entries are not yet available.
    ///
    /// Each returned vector has one entry per flag selected in
    /// [`crate::PipelineStatisticFlags`], ordered from lowest to highest bit.
    pub fn query_pool_statistics_results(
        &self,
        handle: QueryPoolHandle,
        first_query: u32,
        count: u32,
    ) -> Result<Vec<Option<Vec<u64>>>, RhiError> {
        let fallback = {
            let state = self.lock_state();
            let pool = state
                .query_pools
                .get(handle)
                .ok_or(RhiError::InvalidHandle("query pool"))?;
            validate_query_range(pool, first_query, count)?;
            if pool.desc.query_type != QueryType::PipelineStatistics {
                return Err(RhiError::InvalidArgument(
                    "query_pool_statistics_results requires a PipelineStatistics query pool"
                        .to_string(),
                ));
            }
            let start = first_query as usize;
            pool.statistic_results[start..start + count as usize].to_vec()
        };
        if let Some(backend) = &self.backend_device
            && let Some(results) =
                backend.query_pool_statistics_results(handle, first_query, count)?
        {
            return Ok(results);
        }
        Ok(fallback)
    }

    /// Reset a query range so its results become unavailable again.
    pub fn reset_query_pool(
        &self,
        handle: QueryPoolHandle,
        first_query: u32,
        count: u32,
    ) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            let pool = state
                .query_pools
                .get(handle)
                .ok_or(RhiError::InvalidHandle("query pool"))?;
            validate_query_range(pool, first_query, count)?;
        }
        if let Some(backend) = &self.backend_device {
            backend.reset_query_pool(handle, first_query, count)?;
        }
        let mut state = self.lock_state();
        let pool = state
            .query_pools
            .get_mut(handle)
            .ok_or(RhiError::InvalidHandle("query pool"))?;
        let start = first_query as usize;
        let end = start + count as usize;
        for result in &mut pool.results[start..end] {
            *result = None;
        }
        for result in &mut pool.statistic_results[start..end] {
            *result = None;
        }
        Ok(())
    }

    pub(crate) fn command_write_timestamp(
        &self,
        list: CommandListHandle,
        pool: QueryPoolHandle,
        query: u32,
        stage: PipelineStage,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        require_any_encoder(&state, list, "write_timestamp")?;
        validate_query_index(&state, pool, query, QueryKind::Timestamp)?;
        if stage.is_empty() || stage.bits() & !PipelineStage::ALL_COMMANDS.bits() != 0 {
            return Err(RhiError::InvalidArgument(
                "timestamp pipeline stage must be a non-empty known stage mask".to_string(),
            ));
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_write_timestamp(list, pool, query, stage)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .commands
            .push(RecordedCommand::WriteTimestamp { pool, query, stage });
        Ok(())
    }

    pub(crate) fn command_begin_query(
        &self,
        list: CommandListHandle,
        pool: QueryPoolHandle,
        query: u32,
    ) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            require_render_or_compute_encoder(&state, list, "begin_query")?;
            validate_query_index(&state, pool, query, QueryKind::NonTimestamp)?;
            if state
                .command_lists
                .get(list)
                .expect("validated command list remains present")
                .encoder_state
                .active_queries
                .contains(&(pool, query))
            {
                return Err(RhiError::InvalidArgument(format!(
                    "query {query} in pool is already active"
                )));
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.command_begin_query(list, pool, query)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .encoder_state
            .active_queries
            .insert((pool, query));
        command_list
            .commands
            .push(RecordedCommand::BeginQuery { pool, query });
        Ok(())
    }

    pub(crate) fn command_end_query(
        &self,
        list: CommandListHandle,
        pool: QueryPoolHandle,
        query: u32,
    ) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            let command_list = require_render_or_compute_encoder(&state, list, "end_query")?;
            validate_query_index(&state, pool, query, QueryKind::NonTimestamp)?;
            if !command_list
                .encoder_state
                .active_queries
                .contains(&(pool, query))
            {
                return Err(RhiError::InvalidArgument(format!(
                    "query {query} in pool is not active"
                )));
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.command_end_query(list, pool, query)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .encoder_state
            .active_queries
            .remove(&(pool, query));
        command_list
            .commands
            .push(RecordedCommand::EndQuery { pool, query });
        Ok(())
    }

    pub(crate) fn command_begin_debug_label(
        &self,
        list: CommandListHandle,
        label: &str,
    ) -> Result<(), RhiError> {
        let next_depth = {
            let state = self.lock_state();
            let command_list = require_any_encoder(&state, list, "begin_debug_label")?;
            validate_debug_label(label)?;
            command_list
                .encoder_state
                .debug_label_depth
                .checked_add(1)
                .ok_or_else(|| {
                    RhiError::InvalidArgument("debug label depth overflows u32".to_string())
                })?
        };
        if let Some(backend) = &self.backend_device {
            backend.command_begin_debug_label(list, label)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.debug_label_depth = next_depth;
        command_list
            .commands
            .push(RecordedCommand::BeginDebugLabel(label.to_string()));
        Ok(())
    }

    pub(crate) fn command_insert_debug_label(
        &self,
        list: CommandListHandle,
        label: &str,
    ) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            require_any_encoder(&state, list, "insert_debug_label")?;
            validate_debug_label(label)?;
        }
        if let Some(backend) = &self.backend_device {
            backend.command_insert_debug_label(list, label)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .commands
            .push(RecordedCommand::InsertDebugLabel(label.to_string()));
        Ok(())
    }

    pub(crate) fn command_end_debug_label(&self, list: CommandListHandle) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            let command_list = require_any_encoder(&state, list, "end_debug_label")?;
            if command_list.encoder_state.debug_label_depth == 0 {
                return Err(RhiError::InvalidArgument(
                    "no debug label is open on the command list".to_string(),
                ));
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.command_end_debug_label(list)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.debug_label_depth -= 1;
        command_list.commands.push(RecordedCommand::EndDebugLabel);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryKind {
    Timestamp,
    NonTimestamp,
}

fn validate_query_range(
    pool: &QueryPoolResource,
    first_query: u32,
    count: u32,
) -> Result<(), RhiError> {
    if count == 0 {
        return Err(RhiError::InvalidArgument(
            "query range count must be greater than zero".to_string(),
        ));
    }
    let end = first_query
        .checked_add(count)
        .ok_or_else(|| RhiError::InvalidArgument("query range overflows u32".to_string()))?;
    if end > pool.desc.count {
        return Err(RhiError::InvalidArgument(format!(
            "query range [{first_query}, {end}) exceeds query pool count {}",
            pool.desc.count
        )));
    }
    Ok(())
}

fn validate_query_index(
    state: &DeviceState,
    pool: QueryPoolHandle,
    query: u32,
    kind: QueryKind,
) -> Result<(), RhiError> {
    let resource = state
        .query_pools
        .get(pool)
        .ok_or(RhiError::InvalidHandle("query pool"))?;
    if query >= resource.desc.count {
        return Err(RhiError::InvalidArgument(format!(
            "query index {query} exceeds query pool count {}",
            resource.desc.count
        )));
    }
    match (kind, resource.desc.query_type) {
        (QueryKind::Timestamp, QueryType::Timestamp) => {}
        (QueryKind::Timestamp, other) => {
            return Err(RhiError::InvalidArgument(format!(
                "write_timestamp requires a Timestamp query pool, got {other:?}"
            )));
        }
        (QueryKind::NonTimestamp, QueryType::Timestamp) => {
            return Err(RhiError::InvalidArgument(
                "timestamp query pools use write_timestamp, not begin/end query".to_string(),
            ));
        }
        (QueryKind::NonTimestamp, _) => {}
    }
    Ok(())
}

fn validate_debug_label(label: &str) -> Result<(), RhiError> {
    if label.trim().is_empty() || label.contains('\0') {
        return Err(RhiError::InvalidArgument(
            "debug label must not be empty or contain NUL".to_string(),
        ));
    }
    Ok(())
}

fn command_query_pool(command: &RecordedCommand) -> Option<QueryPoolHandle> {
    match command {
        RecordedCommand::WriteTimestamp { pool, .. }
        | RecordedCommand::BeginQuery { pool, .. }
        | RecordedCommand::EndQuery { pool, .. } => Some(*pool),
        _ => None,
    }
}

fn require_any_encoder<'a>(
    state: &'a DeviceState,
    list: CommandListHandle,
    _command: &'static str,
) -> Result<&'a CommandListResource, RhiError> {
    let command_list = state
        .command_lists
        .get(list)
        .ok_or(RhiError::InvalidHandle("command list"))?;
    if command_list.state != CommandListState::Recording {
        return Err(RhiError::CommandListNotRecording);
    }
    check_recording_thread(command_list)?;
    if command_list.encoder.is_none() {
        return Err(RhiError::EncoderNotOpen);
    }
    Ok(command_list)
}

fn require_render_or_compute_encoder<'a>(
    state: &'a DeviceState,
    list: CommandListHandle,
    command: &'static str,
) -> Result<&'a CommandListResource, RhiError> {
    let command_list = require_any_encoder(state, list, command)?;
    match command_list.encoder {
        Some(OpenEncoder::RenderPass { .. } | OpenEncoder::Compute) => Ok(command_list),
        Some(encoder) => Err(RhiError::InvalidCommandForEncoder {
            encoder: encoder_name(encoder.kind()),
            command,
        }),
        None => Err(RhiError::EncoderNotOpen),
    }
}
