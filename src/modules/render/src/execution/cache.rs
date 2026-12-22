//! Plan-bound GPU resources and render-pass objects cached across frames.

use std::collections::{BTreeMap, BTreeSet};

use resonate_rhi::{Device, FramebufferHandle, RenderPassHandle, RhiError, TextureViewHandle};

use crate::graph::{ExecutionPlan, RenderGraph, ResolutionPlan, ResourceDesc, ResourceId};

use super::executor::{PreparedGroup, prepare_render_pass_groups};
use super::{GpuResource, RenderExecutionError, RenderResources};

const MAX_CACHED_ATTACHMENT_VARIANTS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct AttachmentVariantKey(Vec<(ResourceId, GpuResource)>);

#[derive(Debug)]
struct PreparedVariant {
    framebuffers: Vec<FramebufferHandle>,
    texture_views: Vec<TextureViewHandle>,
    prepared_groups: BTreeMap<u32, PreparedGroup>,
}

#[derive(Debug)]
struct CacheContent {
    plan: ExecutionPlan,
    resolution: ResolutionPlan,
    descriptors: BTreeMap<ResourceId, ResourceDesc>,
    external: BTreeMap<ResourceId, GpuResource>,
    attachment_resources: BTreeSet<ResourceId>,
    current_key: AttachmentVariantKey,
    variants: BTreeMap<AttachmentVariantKey, PreparedVariant>,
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
        let CacheContent {
            mut framebuffers,
            mut texture_views,
            variants,
            render_passes,
            resources: owned_resources,
            ..
        } = self;
        for (_, variant) in variants {
            framebuffers.extend(variant.framebuffers);
            texture_views.extend(variant.texture_views);
        }
        RetiredObjects {
            framebuffers,
            render_passes,
            texture_views,
            resources: resources.then_some(owned_resources),
        }
    }
}

/// Reusable GPU resources, texture views, render passes, and framebuffers for
/// one compiled plan and resolution. Render-pass objects are additionally
/// cached per set of external attachment bindings so alternating swapchain
/// images or triple-buffered external targets do not rebuild framebuffers every
/// frame.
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
    /// or external bindings changed. Returns whether cached state changed. A
    /// failed rebuild leaves the previous cache state untouched.
    pub fn update(
        &mut self,
        device: &Device,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
    ) -> Result<bool, RenderExecutionError> {
        if self.destroyed {
            return Ok(false);
        }
        let Some(content) = self.content.as_ref() else {
            return Ok(false);
        };
        let descriptors = collect_descriptors(graph, plan)?;
        if content.plan != *plan
            || content.resolution != *resolution
            || content.descriptors != descriptors
        {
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
            return Ok(true);
        }
        if content.external == *external {
            return Ok(false);
        }
        let new_key = attachment_variant_key(external, &content.attachment_resources);
        let previous_external = content.external.clone();
        let mut evicted: Vec<RetiredObjects> = Vec::new();
        {
            let content = self
                .content
                .as_mut()
                .expect("content presence checked above");
            content
                .resources
                .update_external_bindings(device, graph, plan, resolution, external)?;
            if new_key != content.current_key {
                if let Some(next_variant) = content.variants.remove(&new_key) {
                    let old_key = std::mem::replace(&mut content.current_key, new_key);
                    let old_variant = PreparedVariant {
                        framebuffers: std::mem::replace(
                            &mut content.framebuffers,
                            next_variant.framebuffers,
                        ),
                        texture_views: std::mem::replace(
                            &mut content.texture_views,
                            next_variant.texture_views,
                        ),
                        prepared_groups: std::mem::replace(
                            &mut content.prepared_groups,
                            next_variant.prepared_groups,
                        ),
                    };
                    content.variants.insert(old_key, old_variant);
                } else {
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
                            let obsolete_render_passes: Vec<RenderPassHandle> = old_render_passes
                                .into_iter()
                                .filter(|render_pass| !content.render_passes.contains(render_pass))
                                .collect();
                            let old_prepared_groups = std::mem::replace(
                                &mut content.prepared_groups,
                                prepared_groups.groups,
                            );
                            let old_key = std::mem::replace(&mut content.current_key, new_key);
                            content.variants.insert(
                                old_key,
                                PreparedVariant {
                                    framebuffers: old_framebuffers,
                                    texture_views: old_views,
                                    prepared_groups: old_prepared_groups,
                                },
                            );
                            if !obsolete_render_passes.is_empty() {
                                evicted.push(RetiredObjects {
                                    framebuffers: Vec::new(),
                                    render_passes: obsolete_render_passes,
                                    texture_views: Vec::new(),
                                    resources: None,
                                });
                            }
                            while content.variants.len() > MAX_CACHED_ATTACHMENT_VARIANTS {
                                let Some(first_key) = content.variants.keys().next().cloned()
                                else {
                                    break;
                                };
                                if let Some(variant) = content.variants.remove(&first_key) {
                                    evicted.push(RetiredObjects {
                                        framebuffers: variant.framebuffers,
                                        render_passes: Vec::new(),
                                        texture_views: variant.texture_views,
                                        resources: None,
                                    });
                                }
                            }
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
            }
            content.external = external.clone();
        }
        for retired in evicted {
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
        let mut framebuffers = std::mem::take(&mut content.framebuffers);
        let render_passes = std::mem::take(&mut content.render_passes);
        let mut texture_views = std::mem::take(&mut content.texture_views);
        content.prepared_groups.clear();
        content.current_key = AttachmentVariantKey(Vec::new());
        for (_, variant) in std::mem::take(&mut content.variants) {
            framebuffers.extend(variant.framebuffers);
            texture_views.extend(variant.texture_views);
        }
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

fn attachment_variant_key(
    external: &BTreeMap<ResourceId, GpuResource>,
    attachment_resources: &BTreeSet<ResourceId>,
) -> AttachmentVariantKey {
    let mut entries = Vec::new();
    for &resource in attachment_resources {
        if let Some(binding) = external.get(&resource) {
            entries.push((resource, *binding));
        }
    }
    entries.sort();
    AttachmentVariantKey(entries)
}

fn build_content(
    device: &Device,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    resolution: &ResolutionPlan,
    external: &BTreeMap<ResourceId, GpuResource>,
) -> Result<CacheContent, RenderExecutionError> {
    let descriptors = collect_descriptors(graph, plan)?;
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
    let current_key = attachment_variant_key(external, &attachment_resources);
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
        attachment_resources,
        current_key,
        variants: BTreeMap::new(),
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
