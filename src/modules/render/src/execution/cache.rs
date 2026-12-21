//! Plan-bound GPU resources and render-pass objects cached across frames.

use std::collections::{BTreeMap, BTreeSet};

use resonate_rhi::{Device, FramebufferHandle, RenderPassHandle, RhiError, TextureViewHandle};

use crate::graph::{ExecutionPlan, RenderGraph, ResolutionPlan, ResourceDesc, ResourceId};

use super::executor::{PreparedGroup, prepare_render_pass_groups};
use super::{GpuResource, RenderExecutionError, RenderResources};

#[derive(Debug)]
struct CacheContent {
    plan: ExecutionPlan,
    resolution: ResolutionPlan,
    descriptors: BTreeMap<ResourceId, ResourceDesc>,
    external: BTreeMap<ResourceId, GpuResource>,
    resources: RenderResources,
    render_passes: Vec<RenderPassHandle>,
    framebuffers: Vec<FramebufferHandle>,
    texture_views: Vec<TextureViewHandle>,
    prepared_groups: BTreeMap<u32, PreparedGroup>,
}

#[derive(Debug)]
struct RetiredObjects {
    framebuffers: Vec<FramebufferHandle>,
    render_passes: Vec<RenderPassHandle>,
    texture_views: Vec<TextureViewHandle>,
    resources: Option<RenderResources>,
}

impl RetiredObjects {
    fn destroy(self, device: &Device) {
        for &framebuffer in self.framebuffers.iter().rev() {
            let _ = device.destroy_framebuffer(framebuffer);
        }
        for &render_pass in self.render_passes.iter().rev() {
            let _ = device.destroy_render_pass(render_pass);
        }
        for &view in self.texture_views.iter().rev() {
            let _ = device.destroy_texture_view(view);
        }
        if let Some(mut resources) = self.resources {
            let _ = resources.destroy(device);
        }
    }
}

impl CacheContent {
    fn retire(self, resources: bool) -> RetiredObjects {
        RetiredObjects {
            framebuffers: self.framebuffers,
            render_passes: self.render_passes,
            texture_views: self.texture_views,
            resources: resources.then_some(self.resources),
        }
    }
}

/// Reusable GPU resources, texture views, render passes, and framebuffers for
/// one compiled plan, resolution, and external-binding set.
#[derive(Debug)]
pub struct RenderFrameCache {
    content: Option<CacheContent>,
    retired: Vec<RetiredObjects>,
    defer_retirement: bool,
    generation: u64,
    destroyed: bool,
}

impl RenderFrameCache {
    pub fn new(
        device: &Device,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
    ) -> Result<Self, RenderExecutionError> {
        Ok(Self {
            content: Some(build_content(device, graph, plan, resolution, external)?),
            retired: Vec::new(),
            defer_retirement: false,
            generation: 1,
            destroyed: false,
        })
    }

    /// Rebuild cached objects when the plan, resolution, resource contracts,
    /// or external bindings changed. Returns whether a rebuild occurred. A
    /// failed rebuild leaves the previous cache state untouched.
    pub fn update(
        &mut self,
        device: &Device,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
    ) -> Result<bool, RenderExecutionError> {
        let Some(content) = self.content.as_ref() else {
            return Ok(false);
        };
        if !self.destroyed {
            let descriptors = collect_descriptors(graph, plan)?;
            if content.plan == *plan
                && content.resolution == *resolution
                && content.descriptors == descriptors
            {
                if content.external == *external {
                    return Ok(false);
                }
                let attachment_resources: BTreeSet<ResourceId> = plan
                    .render_pass_group_lowerings()
                    .iter()
                    .flat_map(|lowering| {
                        lowering
                            .attachments
                            .iter()
                            .map(|attachment| attachment.resource)
                    })
                    .collect();
                let changed: Vec<ResourceId> = external
                    .iter()
                    .filter(|(resource, binding)| content.external.get(resource) != Some(*binding))
                    .map(|(resource, _)| *resource)
                    .collect();
                let changed_attachments = changed
                    .iter()
                    .any(|resource| attachment_resources.contains(resource))
                    || content.external.keys().any(|resource| {
                        !external.contains_key(resource) && attachment_resources.contains(resource)
                    });
                let content = self
                    .content
                    .as_mut()
                    .expect("content presence checked above");
                let previous_external = content.external.clone();
                content
                    .resources
                    .update_external_bindings(device, graph, plan, resolution, external)?;
                if !changed_attachments {
                    content.external = external.clone();
                    self.generation = self.generation.saturating_add(1);
                    return Ok(true);
                }
                let reusable_render_passes = content.render_passes.clone();
                match prepare_render_pass_groups(
                    device,
                    graph,
                    plan,
                    &content.resources,
                    Some(&reusable_render_passes),
                ) {
                    Ok(prepared_groups) => {
                        let old_framebuffers = std::mem::replace(
                            &mut content.framebuffers,
                            prepared_groups.framebuffers,
                        );
                        let old_render_passes = std::mem::replace(
                            &mut content.render_passes,
                            prepared_groups.render_passes,
                        );
                        let old_views = std::mem::replace(
                            &mut content.texture_views,
                            prepared_groups.texture_views,
                        );
                        let obsolete_render_passes = old_render_passes
                            .into_iter()
                            .filter(|render_pass| !content.render_passes.contains(render_pass))
                            .collect();
                        content.prepared_groups = prepared_groups.groups;
                        content.external = external.clone();
                        let retired = RetiredObjects {
                            framebuffers: old_framebuffers,
                            render_passes: obsolete_render_passes,
                            texture_views: old_views,
                            resources: None,
                        };
                        if self.defer_retirement {
                            self.retired.push(retired);
                        } else {
                            retired.destroy(device);
                        }
                        self.generation = self.generation.saturating_add(1);
                        return Ok(true);
                    }
                    Err(error) => {
                        let _ = content.resources.update_external_bindings(
                            device,
                            graph,
                            plan,
                            resolution,
                            &previous_external,
                        );
                        return Err(error);
                    }
                }
            }
        } else {
            return Ok(false);
        }
        let next = build_content(device, graph, plan, resolution, external)?;
        if let Some(previous) = self.content.replace(next) {
            let retired = previous.retire(true);
            if self.defer_retirement {
                self.retired.push(retired);
            } else {
                retired.destroy(device);
            }
        }
        self.generation = self.generation.saturating_add(1);
        Ok(true)
    }

    /// Keep replaced cache objects alive until [`Self::drain_retired`] is
    /// called, so multi-frame-in-flight renderers never destroy GPU objects
    /// that an earlier frame may still reference.
    pub fn set_defer_retirement(&mut self, defer: bool) {
        self.defer_retirement = defer;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_destroyed(&self) -> bool {
        self.destroyed
    }

    fn content(&self) -> &CacheContent {
        self.content
            .as_ref()
            .expect("render frame cache content is present until destroyed")
    }

    pub fn resources(&self) -> &RenderResources {
        &self.content().resources
    }

    pub fn render_passes(&self) -> &[RenderPassHandle] {
        &self.content().render_passes
    }

    pub fn framebuffers(&self) -> &[FramebufferHandle] {
        &self.content().framebuffers
    }

    pub fn texture_views(&self) -> &[TextureViewHandle] {
        &self.content().texture_views
    }

    pub(super) fn prepared_groups(&self) -> &BTreeMap<u32, PreparedGroup> {
        &self.content().prepared_groups
    }

    /// Begin-info prepared for one render pass group, if present.
    pub fn group_begin_info(&self, group_index: u32) -> Option<&resonate_rhi::RenderPassBeginInfo> {
        self.content
            .as_ref()?
            .prepared_groups
            .get(&group_index)
            .map(|group| &group.begin_info)
    }

    /// Release render-pass-bound objects (framebuffers, render passes, and
    /// texture views) while retaining owned GPU resources. Used before
    /// recreating a swapchain so external image views no longer pin old images.
    pub fn release_render_pass_objects(&mut self, device: &Device) -> Result<(), RhiError> {
        let Some(content) = self.content.as_mut() else {
            return Ok(());
        };
        let framebuffers = std::mem::take(&mut content.framebuffers);
        let render_passes = std::mem::take(&mut content.render_passes);
        let texture_views = std::mem::take(&mut content.texture_views);
        content.prepared_groups.clear();
        for &framebuffer in framebuffers.iter().rev() {
            let _ = device.destroy_framebuffer(framebuffer);
        }
        for &render_pass in render_passes.iter().rev() {
            let _ = device.destroy_render_pass(render_pass);
        }
        for &view in texture_views.iter().rev() {
            let _ = device.destroy_texture_view(view);
        }
        self.generation = self.generation.saturating_add(1);
        Ok(())
    }

    /// Destroy retired cache objects after all GPU frames that could still
    /// reference them have completed.
    pub fn drain_retired(&mut self, device: &Device) {
        let retired = std::mem::take(&mut self.retired);
        for objects in retired {
            objects.destroy(device);
        }
    }

    pub fn retired_count(&self) -> usize {
        self.retired.len()
    }

    pub fn plan(&self) -> &ExecutionPlan {
        &self.content().plan
    }

    pub fn resolution(&self) -> &ResolutionPlan {
        &self.content().resolution
    }

    pub fn external_bindings(&self) -> &BTreeMap<ResourceId, GpuResource> {
        &self.content().external
    }

    /// Destroy cached objects and owned resources. External bindings remain
    /// owned by their caller.
    pub fn destroy(&mut self, device: &Device) -> Result<(), RhiError> {
        if self.destroyed {
            return Ok(());
        }
        if let Some(content) = self.content.take() {
            content.retire(true).destroy(device);
        }
        self.drain_retired(device);
        self.destroyed = true;
        Ok(())
    }
}

fn build_content(
    device: &Device,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    resolution: &ResolutionPlan,
    external: &BTreeMap<ResourceId, GpuResource>,
) -> Result<CacheContent, RenderExecutionError> {
    let descriptors = collect_descriptors(graph, plan)?;
    let mut resources = RenderResources::create(graph, plan, resolution, device, external)?;
    let prepared = match prepare_render_pass_groups(device, graph, plan, &resources, None) {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = resources.destroy(device);
            return Err(error);
        }
    };
    Ok(CacheContent {
        plan: plan.clone(),
        resolution: resolution.clone(),
        descriptors,
        external: external.clone(),
        resources,
        render_passes: prepared.render_passes,
        framebuffers: prepared.framebuffers,
        texture_views: prepared.texture_views,
        prepared_groups: prepared.groups,
    })
}

fn collect_descriptors(
    graph: &RenderGraph,
    plan: &ExecutionPlan,
) -> Result<BTreeMap<ResourceId, ResourceDesc>, RenderExecutionError> {
    let mut descriptors = BTreeMap::new();
    for &resource in plan.resources() {
        let desc = graph
            .resource(resource)
            .ok_or(RenderExecutionError::MissingGpuResource(resource))?;
        descriptors.insert(resource, desc.clone());
    }
    Ok(descriptors)
}
