//! Release of cached graph-target views and descriptor bindings.
//!
//! The renderer keeps sampled views and descriptor sets for targets that live
//! outside the graph (swapchain/HDR attachments, cloud history and cloud
//! output). These methods unbind and drop them before those targets are
//! rebuilt or destroyed; the next recorded frame recreates them lazily.

use super::*;

impl ForwardSceneRenderer {
    /// Release TAA sampled views and descriptor sets before graph targets are
    /// rebuilt or destroyed. Call only after in-flight frames have drained;
    /// the next recorded TAA pass lazily recreates the binding sets.
    pub fn release_taa_sources(&mut self, device: &Device) -> Result<(), RhiError> {
        if let Some(shader) = self.taa_shader.as_mut() {
            shader.release_sets(device)?;
        }
        for view in [
            self.taa_scene_view.take(),
            self.taa_motion_view.take(),
            self.taa_history_view.take(),
        ]
        .into_iter()
        .flatten()
        {
            device.destroy_texture_view(view)?;
        }
        self.taa_scene_texture = None;
        self.taa_motion_texture = None;
        self.taa_history_texture = None;
        self.taa_pipeline = None;
        self.reset_temporal_history();
        Ok(())
    }

    /// Release the sampled views bound into the cloud descriptor sets before
    /// external targets are rebuilt. The next recorded cloud pass recreates
    /// them lazily.
    ///
    /// The descriptor sets are rebound to the placeholder view first: the RHI
    /// rejects destroying a texture view that a binding set still references.
    pub fn release_cloud_sources(&mut self, device: &Device) -> Result<(), RhiError> {
        if let Some(placeholder) = self.cloud_placeholder_view {
            if self.cloud_depth_view.is_some() {
                if let Some(state) = self.cloud_march_shader.as_ref() {
                    state.update_dynamic_texture(device, "sceneDepth", placeholder)?;
                }
                if let Some(state) = self.cloud_composite_shader.as_ref() {
                    state.update_dynamic_texture(device, "sceneDepth", placeholder)?;
                }
            }
            if self.cloud_history_view.is_some()
                && let Some(state) = self.cloud_march_shader.as_ref()
            {
                state.update_dynamic_texture(device, "cloudHistory", placeholder)?;
            }
            if self.cloud_output_view.is_some()
                && let Some(state) = self.cloud_composite_shader.as_ref()
            {
                state.update_dynamic_texture(device, "cloudSource", placeholder)?;
            }
        }
        for view in [
            self.cloud_depth_view.take(),
            self.cloud_history_view.take(),
            self.cloud_output_view.take(),
        ]
        .into_iter()
        .flatten()
        {
            device.destroy_texture_view(view)?;
        }
        self.cloud_depth_texture = None;
        self.cloud_history_texture = None;
        self.cloud_output_texture = None;
        self.request_cloud_history_reset();
        Ok(())
    }

    /// Release every sampled view and descriptor binding the renderer caches
    /// for graph targets before those targets are rebuilt or destroyed.
    ///
    /// Call only after in-flight frames have drained. The next recorded pass
    /// lazily recreates the views from the new graph resources.
    pub fn release_target_sources(&mut self, device: &Device) -> Result<(), RhiError> {
        let placeholder = self
            .textures
            .texture(PLACEHOLDER_WHITE_ASSET_ID)
            .map(|texture| texture.view)
            .ok_or_else(|| {
                RhiError::InvalidArgument("placeholder texture is missing".to_string())
            })?;
        self.release_taa_sources(device)?;
        self.release_cloud_sources(device)?;
        self.release_ssao_sources(device, placeholder)?;
        self.bloom_prefilter.release_source(device, placeholder)?;
        for stage in &mut self.bloom_down {
            stage.release_source(device, placeholder)?;
        }
        for stage in &mut self.bloom_up {
            stage.release_sources(device, placeholder)?;
        }
        self.bloom_composite.release_sources(device, placeholder)?;
        self.pass_buffers.release_ssao_texture(device)?;
        self.ssao_bound_texture = None;
        release_fullscreen_source(
            device,
            &self.tonemap_shader,
            &mut self.tonemap_texture,
            &mut self.tonemap_view,
            placeholder,
        )?;
        release_fullscreen_source(
            device,
            &self.fxaa_shader,
            &mut self.fxaa_texture,
            &mut self.fxaa_view,
            placeholder,
        )?;
        release_fullscreen_source(
            device,
            &self.present_blit_shader,
            &mut self.present_blit_texture,
            &mut self.present_blit_view,
            placeholder,
        )?;
        Ok(())
    }

    /// Release the SSAO source views bound into the SSAO pass descriptor sets.
    fn release_ssao_sources(
        &mut self,
        device: &Device,
        placeholder: TextureViewHandle,
    ) -> Result<(), RhiError> {
        if self.ssao_depth_view.is_some() {
            if let Some(state) = self.ssao_shader.as_ref() {
                state.write_source(device, placeholder)?;
            }
            if let Some(state) = self.ssao_blur_shader.as_ref() {
                state.write_source(device, 0, placeholder)?;
            }
        }
        if self.ssao_raw_view.is_some()
            && let Some(state) = self.ssao_blur_shader.as_ref()
        {
            state.write_source(device, 1, placeholder)?;
        }
        self.ssao_depth_texture = None;
        self.ssao_raw_texture = None;
        for view in [self.ssao_depth_view.take(), self.ssao_raw_view.take()]
            .into_iter()
            .flatten()
        {
            device.destroy_texture_view(view)?;
        }
        Ok(())
    }
}
