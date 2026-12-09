//! RenderBackendRegistry — dispatches renderer creation by model format.
//!
//! Unlike TTS (one active adapter at a time), avatar rendering needs multiple
//! backends active simultaneously: Bevy for VRM, Live2D for .moc3, etc.
//! The registry maps ModelFormat → backend and falls through priority order
//! when multiple backends support the same format.
//!
//! Follows the TTS registry pattern: OnceCell global, HashMap + priority Vec.

use super::backend::{AvatarError, ModelFormat, RenderBackend};
use super::frame::AvatarConfig;
use super::renderer::AvatarRenderer;
use super::types::AvatarModel;
use crate::clog_info;
use once_cell::sync::OnceCell;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;

/// Registry that dispatches renderer creation by model format.
///
/// Multiple backends can be active simultaneously (Bevy for VRM, Live2D for .moc3).
/// When multiple backends support the same format, the first registered (highest
/// priority) that is initialized wins.
pub struct RenderBackendRegistry {
    backends: HashMap<&'static str, Arc<RwLock<dyn RenderBackend>>>,
    /// Registration order = priority order (first registered = highest priority)
    priority: Vec<&'static str>,
}

impl RenderBackendRegistry {
    pub fn new() -> Self {
        Self {
            backends: HashMap::new(),
            priority: Vec::new(),
        }
    }

    /// Register a backend. Order matters — first registered = highest priority
    /// when multiple backends support the same format.
    pub fn register(&mut self, backend: Arc<RwLock<dyn RenderBackend>>) {
        let name = backend.read().name();
        clog_info!("🎨 Avatar registry: registering backend '{}'", name);
        self.priority.push(name);
        self.backends.insert(name, backend);
    }

    /// Get a backend by name.
    pub fn get(&self, name: &str) -> Option<Arc<RwLock<dyn RenderBackend>>> {
        self.backends.get(name).cloned()
    }

    /// List all registered backends in priority order.
    pub fn list(&self) -> Vec<(&'static str, bool)> {
        self.priority
            .iter()
            .filter_map(|name| {
                self.backends
                    .get(name)
                    .map(|b| (*name, b.read().is_initialized()))
            })
            .collect()
    }

    /// Find the best backend for a given model format.
    ///
    /// Iterates in priority order, returns the first initialized backend
    /// that supports the requested format.
    pub fn backend_for_format(
        &self,
        format: ModelFormat,
    ) -> Option<Arc<RwLock<dyn RenderBackend>>> {
        for name in &self.priority {
            if let Some(backend) = self.backends.get(name) {
                let guard = backend.read();
                if guard.is_initialized() && guard.supported_formats().contains(&format) {
                    return Some(backend.clone());
                }
            }
        }
        None
    }

    /// Create a renderer for a model, dispatching to the appropriate backend.
    ///
    /// 1. Infer format from model filename
    /// 2. Find the best backend for that format
    /// 3. Delegate to backend.create_renderer()
    pub fn create_renderer(
        &self,
        model: &AvatarModel,
        config: &AvatarConfig,
    ) -> Result<Box<dyn AvatarRenderer>, AvatarError> {
        let format = ModelFormat::from_filename(model.filename).ok_or_else(|| {
            AvatarError::UnsupportedFormat(format!(
                "Cannot determine format for '{}'",
                model.filename
            ))
        })?;

        let backend = self.backend_for_format(format).ok_or_else(|| {
            // A 3D model in a build without the Bevy backend: name the missing
            // feature instead of a generic "not initialized" — the backend will
            // never initialize in this binary, and no 2D backend stands in for it.
            #[cfg(not(feature = "avatar-3d"))]
            {
                if format.is_3d() {
                    return AvatarError::Avatar3dNotCompiled(format!(
                        "Avatar model '{}' ({:?})",
                        model.filename, format
                    ));
                }
            }
            AvatarError::NotInitialized(format!("No initialized backend for format {:?}", format))
        })?;

        let result = backend.read().create_renderer(model, config);
        result
    }
}

impl Default for RenderBackendRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// Global registry (TTS-style OnceCell pattern)
// =============================================================================

static AVATAR_REGISTRY: OnceCell<Arc<RwLock<RenderBackendRegistry>>> = OnceCell::new();

/// Get the global avatar backend registry.
pub fn get_registry() -> Arc<RwLock<RenderBackendRegistry>> {
    match AVATAR_REGISTRY.get() {
        Some(registry) => registry.clone(),
        None => init_registry(),
    }
}

/// Initialize the global avatar backend registry with default backends.
pub fn init_registry() -> Arc<RwLock<RenderBackendRegistry>> {
    use super::backends::{Live2DBackend, ProceduralBackend};

    AVATAR_REGISTRY
        .get_or_init(|| {
            let mut reg = RenderBackendRegistry::new();

            // Bevy 3D — highest priority for VRM/glTF (GPU rendering). Compiled only
            // under `avatar-3d`; without it, VRM/glTF requests are refused by
            // `create_renderer` with `AvatarError::Avatar3dNotCompiled`.
            #[cfg(feature = "avatar-3d")]
            {
                let mut bevy = super::backends::Bevy3DBackend::new();
                let _ = bevy.initialize(); // non-blocking, checks if Bevy app is ready
                reg.register(Arc::new(RwLock::new(bevy)));
            }

            // Live2D — sprite-sheet compositing for .moc3 / sprite-sheet formats
            let mut live2d = Live2DBackend::new();
            let _ = live2d.initialize(); // always succeeds (pure CPU compositing)
            reg.register(Arc::new(RwLock::new(live2d)));

            // Procedural — universal fallback (always works, zero dependencies)
            let mut procedural = ProceduralBackend::new();
            let _ = procedural.initialize(); // always succeeds
            reg.register(Arc::new(RwLock::new(procedural)));

            clog_info!(
                "🎨 Avatar registry initialized with {} backends",
                reg.backends.len()
            );
            Arc::new(RwLock::new(reg))
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_basics() {
        let reg = RenderBackendRegistry::new();
        assert!(reg.list().is_empty());
        assert!(reg.backend_for_format(ModelFormat::Vrm0x).is_none());
    }

    #[test]
    fn test_registry_with_procedural() {
        use super::super::backends::ProceduralBackend;

        let mut reg = RenderBackendRegistry::new();
        let mut backend = ProceduralBackend::new();
        backend.initialize().unwrap();
        reg.register(Arc::new(RwLock::new(backend)));

        assert_eq!(reg.list().len(), 1);
        assert_eq!(reg.list()[0], ("procedural", true));

        // Procedural doesn't support VRM
        assert!(reg.backend_for_format(ModelFormat::Vrm0x).is_none());
        // Procedural supports StaticImage (universal fallback)
        assert!(reg.backend_for_format(ModelFormat::StaticImage).is_some());
    }

    #[test]
    fn test_registry_with_live2d() {
        use super::super::backends::Live2DBackend;

        let mut reg = RenderBackendRegistry::new();
        let mut backend = Live2DBackend::new();
        backend.initialize().unwrap();
        reg.register(Arc::new(RwLock::new(backend)));

        assert_eq!(reg.list().len(), 1);
        assert_eq!(reg.list()[0], ("live2d", true));

        // Live2D supports its formats
        assert!(reg.backend_for_format(ModelFormat::Live2D).is_some());
        assert!(reg.backend_for_format(ModelFormat::SpriteSheet).is_some());
        // But not VRM
        assert!(reg.backend_for_format(ModelFormat::Vrm0x).is_none());
    }

    #[test]
    fn test_registry_multi_backend_dispatch() {
        use super::super::backends::{Live2DBackend, ProceduralBackend};

        let mut reg = RenderBackendRegistry::new();

        let mut live2d = Live2DBackend::new();
        live2d.initialize().unwrap();
        reg.register(Arc::new(RwLock::new(live2d)));

        let mut procedural = ProceduralBackend::new();
        procedural.initialize().unwrap();
        reg.register(Arc::new(RwLock::new(procedural)));

        assert_eq!(reg.list().len(), 2);

        // Live2D should handle .moc3
        let backend = reg.backend_for_format(ModelFormat::Live2D).unwrap();
        assert_eq!(backend.read().name(), "live2d");

        // SpriteSheet → Live2D (higher priority, registered first)
        let backend = reg.backend_for_format(ModelFormat::SpriteSheet).unwrap();
        assert_eq!(backend.read().name(), "live2d");

        // StaticImage → Procedural (Live2D doesn't support it)
        let backend = reg.backend_for_format(ModelFormat::StaticImage).unwrap();
        assert_eq!(backend.read().name(), "procedural");

        // VRM → none (neither supports it)
        assert!(reg.backend_for_format(ModelFormat::Vrm0x).is_none());
    }

    // what this catches: a build without the `avatar-3d` feature (headless /
    // CPU-only) quietly answering a VRM request with a 2D stand-in or a vague
    // "not initialized" — it must refuse with an error that names the missing
    // feature, because the bevy_3d backend can never come up in that binary.
    // Compiled only without the feature: with it, bevy_3d is the answer.
    #[cfg(not(feature = "avatar-3d"))]
    #[test]
    fn vrm_request_without_avatar_3d_feature_refuses_naming_the_feature() {
        use super::super::backends::{Live2DBackend, ProceduralBackend};
        use super::super::catalog::AVATAR_CATALOG;

        let mut reg = RenderBackendRegistry::new();
        let mut live2d = Live2DBackend::new();
        live2d.initialize().unwrap();
        reg.register(Arc::new(RwLock::new(live2d)));
        let mut procedural = ProceduralBackend::new();
        procedural.initialize().unwrap();
        reg.register(Arc::new(RwLock::new(procedural)));

        let vrm = AVATAR_CATALOG
            .iter()
            .find(|m| ModelFormat::from_filename(m.filename).is_some_and(ModelFormat::is_3d))
            .expect("catalog carries at least one VRM/glTF model");
        let err = match reg.create_renderer(vrm, &AvatarConfig::default()) {
            Ok(_) => panic!("a 3D model must not render without the avatar-3d feature"),
            Err(e) => e,
        };
        assert!(
            matches!(err, AvatarError::Avatar3dNotCompiled(_)),
            "got {err:?}"
        );
        assert!(err.to_string().contains("avatar-3d"), "got {err}");
    }
}
