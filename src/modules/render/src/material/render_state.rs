use resonate_rhi::{
    BlendComponent, BlendFactor, BlendOperation, BlendState, CompareOp, CullMode, DepthStencilState,
};

use super::{MaterialBlendMode, MaterialCullMode, MaterialError, MaterialRenderState};

impl MaterialRenderState {
    /// Convert material blending to RHI color-target blend state.
    pub const fn rhi_blend_state(self) -> Option<BlendState> {
        let (src_factor, dst_factor) = match self.blend {
            MaterialBlendMode::Opaque => return None,
            MaterialBlendMode::Alpha => (BlendFactor::SrcAlpha, BlendFactor::OneMinusSrcAlpha),
            MaterialBlendMode::Premultiplied => (BlendFactor::One, BlendFactor::OneMinusSrcAlpha),
            MaterialBlendMode::Additive => (BlendFactor::SrcAlpha, BlendFactor::One),
        };
        let color = BlendComponent {
            src_factor,
            dst_factor,
            operation: BlendOperation::Add,
        };
        let alpha = match self.blend {
            MaterialBlendMode::Additive => BlendComponent {
                src_factor: BlendFactor::Zero,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
            _ => BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
        };
        Some(BlendState { color, alpha })
    }

    pub const fn rhi_cull_mode(self) -> CullMode {
        match self.cull {
            MaterialCullMode::Back => CullMode::Back,
            MaterialCullMode::Front => CullMode::Front,
            MaterialCullMode::None => CullMode::None,
        }
    }

    /// Convert material depth state for a render pass attachment.
    ///
    /// Returns `None` only when the render pass has no depth/stencil
    /// attachment and the material disables both depth testing and writing.
    /// Materials that require depth state cannot render into a pass without a
    /// depth attachment.
    pub fn rhi_depth_stencil(
        self,
        render_pass_has_depth: bool,
    ) -> Result<Option<DepthStencilState>, MaterialError> {
        if !render_pass_has_depth {
            if self.depth_test || self.depth_write {
                return Err(MaterialError::RenderState {
                    code: "material.depth-attachment-missing".to_string(),
                    message: "material uses depth test/write but the render pass has no depth/stencil attachment"
                        .to_string(),
                });
            }
            return Ok(None);
        }
        if self.depth_write && !self.depth_test {
            return Err(MaterialError::RenderState {
                code: "material.invalid-render-state".to_string(),
                message: "material cannot enable depth_write while depth_test is disabled"
                    .to_string(),
            });
        }
        Ok(Some(DepthStencilState {
            depth_test: self.depth_test,
            depth_write: self.depth_write,
            // Engine clip-space depth is reverse-Z (near = 1, far = 0).
            depth_compare: CompareOp::Greater,
        }))
    }
}
