//! ECS-backed scene DOM: built-in components, document index, and queries

use std::collections::{BTreeMap, BTreeSet};

use resonate_ecs::{ChangeSet, CommandBuffer, ComponentValue, Entity, World};
use resonate_math::{Mat4, Transform};
use resonate_schemas::{ComponentType, RegistryError, TypeLayout, stable_type_id};

use crate::component_codec::encode_scene_component;
use crate::document::{SceneComponent, SceneDocument, SceneError, SceneNode};
use crate::transform::{
    TRANSFORM_BYTES, WORLD_TRANSFORM_BYTES, decode_transform, decode_world_matrix,
    encode_transform, encode_world_matrix, transform_type_id, world_transform_type_id,
};

/// Built-in scene component TypeIds resolved once at registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneComponents {
    pub document_root: u64,
    pub node_meta: u64,
    pub child_of: u64,
    pub node_order: u64,
    pub transform: u64,
    pub world_transform: u64,
}

pub fn document_root_type_id() -> u64 {
    stable_type_id("scene.DocumentRoot")
}

pub fn node_meta_type_id() -> u64 {
    stable_type_id("scene.NodeMeta")
}

pub fn child_of_type_id() -> u64 {
    stable_type_id("scene.ChildOf")
}

pub fn node_order_type_id() -> u64 {
    stable_type_id("scene.NodeOrder")
}

/// Decode the parent entity stored in a `scene.ChildOf` component payload.
pub fn child_of_parent_from_bytes(bytes: &[u8]) -> Option<Entity> {
    if bytes.len() < 8 {
        return None;
    }
    let index = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let generation = u32::from_ne_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let entity = Entity::from_parts(index, generation);
    entity.is_valid().then_some(entity)
}

fn builtin_component(name: &str, size: u32, align: u32) -> ComponentType {
    let qualified_name = format!("scene.{name}");
    ComponentType {
        type_id: stable_type_id(&qualified_name),
        qualified_name,
        module: "scene".to_string(),
        name: name.to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size, align },
        layout_hash: format!("builtin:scene.{name}:v1:{size}:{align}"),
        migrations: Vec::new(),
    }
}

/// Scene metadata stored on entities with `scene.NodeMeta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeMeta {
    pub document_id: u64,
    pub key_hash: u64,
    pub node_type_hash: u64,
}

/// Loaded document record and stable key index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentInfo {
    pub document_id: u64,
    pub name: String,
    pub root: Entity,
    pub nodes: BTreeMap<String, Entity>,
    pub entities: Vec<Entity>,
}

/// Result of loading one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneCommit {
    pub document_id: u64,
    pub root: Entity,
    pub entities: Vec<Entity>,
    pub changes: ChangeSet,
}

/// Scene DOM view over one ECS World.
#[derive(Debug)]
pub struct Scene {
    components: SceneComponents,
    documents: BTreeMap<u64, DocumentInfo>,
    next_document_id: u64,
}

impl Scene {
    /// Register built-in scene components and create a scene view.
    pub fn new(world: &mut World) -> Result<Self, SceneError> {
        world.register_component(builtin_component("DocumentRoot", 8, 8))?;
        world.register_component(builtin_component("NodeMeta", 24, 8))?;
        world.register_component(builtin_component("ChildOf", 8, 4))?;
        world.register_component(builtin_component("NodeOrder", 4, 4))?;
        world.register_component(builtin_component("Transform", TRANSFORM_BYTES as u32, 4))?;
        world.register_component(builtin_component(
            "WorldTransform",
            WORLD_TRANSFORM_BYTES as u32,
            4,
        ))?;
        world.register_relation(child_of_type_id(), 0)?;
        Ok(Self {
            components: SceneComponents {
                document_root: document_root_type_id(),
                node_meta: node_meta_type_id(),
                child_of: child_of_type_id(),
                node_order: node_order_type_id(),
                transform: transform_type_id(),
                world_transform: world_transform_type_id(),
            },
            documents: BTreeMap::new(),
            next_document_id: 1,
        })
    }

    pub fn components(&self) -> SceneComponents {
        self.components
    }

    pub fn documents(&self) -> impl Iterator<Item = &DocumentInfo> {
        self.documents.values()
    }

    pub fn document(&self, document_id: u64) -> Option<&DocumentInfo> {
        self.documents.get(&document_id)
    }

    pub fn entity_for_key(&self, document_id: u64, key: &str) -> Option<Entity> {
        self.documents
            .get(&document_id)
            .and_then(|info| info.nodes.get(key).copied())
    }

    /// Load a parsed source document into ECS entities at a commit boundary.
    pub fn load_document(
        &mut self,
        world: &mut World,
        document: &SceneDocument,
        name: impl Into<String>,
    ) -> Result<SceneCommit, SceneError> {
        self.load_document_with_root(world, document, name, None)
    }

    /// Instantiate a parsed source document at `root_transform`.
    ///
    /// `root_transform` replaces the template root's local transform; every
    /// other node keeps its authored local transform, so its world transform
    /// becomes `root_transform * local`. The source document is not modified
    /// and each call creates an independent document/entity set.
    pub fn instantiate(
        &mut self,
        world: &mut World,
        document: &SceneDocument,
        name: impl Into<String>,
        root_transform: Transform,
    ) -> Result<SceneCommit, SceneError> {
        root_transform
            .to_matrix()
            .map_err(|error| SceneError::InvalidTransform(error.to_string()))?;
        self.load_document_with_root(world, document, name, Some(root_transform))
    }

    fn load_document_with_root(
        &mut self,
        world: &mut World,
        document: &SceneDocument,
        name: impl Into<String>,
        root_override: Option<Transform>,
    ) -> Result<SceneCommit, SceneError> {
        document.validate_components(world.schema_registry())?;
        let mut flat = Vec::new();
        let mut keys = BTreeSet::new();
        collect_nodes(
            &document.root,
            None,
            0,
            root_override,
            Mat4::IDENTITY,
            &mut keys,
            &mut flat,
        )?;

        let document_id = self.next_document_id;
        let mut buffer = CommandBuffer::new();
        let mut placeholders = Vec::with_capacity(flat.len());
        for node in &flat {
            let mut components = vec![
                ComponentValue::new(
                    self.components.node_meta,
                    node_meta_bytes(document_id, &node.key, &node.node_type),
                ),
                ComponentValue::new(self.components.node_order, node.order.to_ne_bytes()),
                ComponentValue::new(self.components.transform, encode_transform(&node.transform)),
                ComponentValue::new(
                    self.components.world_transform,
                    encode_world_matrix(&node.world),
                ),
            ];
            if node.parent.is_none() {
                components.push(ComponentValue::new(
                    self.components.document_root,
                    document_id.to_ne_bytes(),
                ));
            }
            let registry = world.schema_registry();
            for component in &node.components {
                let descriptor = registry
                    .component_by_name(&component.type_name)
                    .ok_or_else(|| SceneError::UnknownComponent(component.type_name.clone()))?;
                if let Some(payload) = encode_scene_component(component, descriptor, registry)? {
                    components.push(ComponentValue::new(descriptor.type_id, payload));
                }
            }
            placeholders.push(buffer.spawn_placeholder(components));
        }
        for (index, node) in flat.iter().enumerate() {
            if let Some(parent_index) = node.parent {
                buffer.add_component(
                    placeholders[index],
                    ComponentValue::new(
                        self.components.child_of,
                        entity_bytes(placeholders[parent_index]),
                    ),
                );
            }
        }
        let result = world.commit_one(&mut buffer);
        if !result.errors.is_empty() || result.spawned.len() != flat.len() {
            let mut rollback = CommandBuffer::new();
            for entity in &result.spawned {
                rollback.despawn(*entity);
            }
            let rollback_result = world.commit_one(&mut rollback);
            let mut message = if result.errors.is_empty() {
                "spawn did not create all scene nodes".to_string()
            } else {
                format!("{:?}", result.errors)
            };
            if !rollback_result.errors.is_empty() {
                message.push_str(&format!("; rollback failed: {:?}", rollback_result.errors));
            }
            return Err(SceneError::CommitFailed(message));
        }
        let entities = result.spawned.clone();
        let changes = result.changes;
        let nodes: BTreeMap<String, Entity> = flat
            .iter()
            .enumerate()
            .map(|(index, node)| (node.key.clone(), entities[index]))
            .collect();
        let info = DocumentInfo {
            document_id,
            name: name.into(),
            root: entities[0],
            nodes,
            entities: entities.clone(),
        };
        self.documents.insert(document_id, info);
        self.next_document_id = self.next_document_id.saturating_add(1);
        Ok(SceneCommit {
            document_id,
            root: entities[0],
            entities,
            changes,
        })
    }

    /// Parse and load a source `.rscene` XML document.
    pub fn load_xml(
        &mut self,
        world: &mut World,
        file: &str,
        xml: &str,
    ) -> Result<SceneCommit, SceneError> {
        let document = SceneDocument::from_xml(file, xml)?;
        self.load_document(world, &document, file)
    }

    /// Unload a document and despawn all of its entities.
    pub fn unload_document(
        &mut self,
        world: &mut World,
        document_id: u64,
    ) -> Result<ChangeSet, SceneError> {
        let info = self
            .documents
            .get(&document_id)
            .cloned()
            .ok_or(SceneError::UnknownDocument(document_id))?;
        for entity in &info.entities {
            if !world.is_alive(*entity) {
                return Err(SceneError::CommitFailed(format!(
                    "scene entity ({}) is no longer alive",
                    entity.index()
                )));
            }
        }
        let mut buffer = CommandBuffer::new();
        for entity in &info.entities {
            buffer.despawn(*entity);
        }
        let result = world.commit_one(&mut buffer);
        if !result.errors.is_empty() {
            return Err(SceneError::CommitFailed(format!("{:?}", result.errors)));
        }
        self.documents.remove(&document_id);
        Ok(result.changes)
    }

    /// Children of a node ordered by `(NodeOrder, Entity)`.
    pub fn children(&self, world: &World, parent: Entity) -> Vec<Entity> {
        let mut children = world.relations_of(self.components.child_of, parent);
        children.sort_by_key(|entity| (self.node_order(world, *entity), *entity));
        children
    }

    /// Read the stored order index of a node, if present.
    pub fn node_order(&self, world: &World, entity: Entity) -> u32 {
        world
            .component_bytes(entity, self.components.node_order)
            .and_then(|bytes| bytes.get(..4))
            .map(|bytes| u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .unwrap_or(u32::MAX)
    }

    /// Read node metadata bytes into a typed value.
    pub fn node_meta(&self, world: &World, entity: Entity) -> Option<NodeMeta> {
        let bytes = world.component_bytes(entity, self.components.node_meta)?;
        if bytes.len() < 24 {
            return None;
        }
        Some(NodeMeta {
            document_id: read_u64(&bytes[0..8]),
            key_hash: read_u64(&bytes[8..16]),
            node_type_hash: read_u64(&bytes[16..24]),
        })
    }

    /// Parent of a node, if any.
    pub fn parent(&self, world: &World, entity: Entity) -> Option<Entity> {
        world.relation_target(entity, self.components.child_of)
    }

    /// Local transform of a node, if it has a `scene.Transform` component.
    pub fn local_transform(&self, world: &World, entity: Entity) -> Option<Transform> {
        world
            .component_bytes(entity, self.components.transform)
            .and_then(decode_transform)
    }

    /// Set a node's local transform and refresh world transforms in its subtree.
    pub fn set_local_transform(
        &mut self,
        world: &mut World,
        entity: Entity,
        transform: Transform,
    ) -> Result<(), SceneError> {
        transform
            .to_matrix()
            .map_err(|error| SceneError::InvalidTransform(error.to_string()))?;
        if !world.is_alive(entity) {
            return Err(SceneError::CommitFailed(format!(
                "scene entity ({}) is no longer alive",
                entity.index()
            )));
        }
        let mut buffer = CommandBuffer::new();
        buffer.set_component(
            entity,
            ComponentValue::new(self.components.transform, encode_transform(&transform)),
        );
        let result = world.commit_one(&mut buffer);
        if !result.errors.is_empty() {
            return Err(SceneError::CommitFailed(format!("{:?}", result.errors)));
        }
        self.update_world_transforms(world, entity)?;
        Ok(())
    }

    /// World matrix of a node computed on demand from its ancestor chain.
    pub fn world_matrix(&self, world: &World, entity: Entity) -> Option<Mat4> {
        if !world.is_alive(entity) {
            return None;
        }
        let mut chain = Vec::new();
        let mut seen = BTreeSet::new();
        let mut current = Some(entity);
        while let Some(node) = current {
            if !seen.insert(node) {
                return None;
            }
            chain.push(node);
            current = self.parent(world, node);
        }
        let mut matrix = Mat4::IDENTITY;
        for node in chain.into_iter().rev() {
            let local = self
                .local_transform(world, node)
                .and_then(|transform| transform.to_matrix().ok())
                .unwrap_or(Mat4::IDENTITY);
            matrix = matrix * local;
        }
        Some(matrix)
    }

    /// World transform decomposed from the composed world matrix; returns
    /// `None` when the hierarchy produces shear or the entity is missing.
    pub fn world_transform(&self, world: &World, entity: Entity) -> Option<Transform> {
        let matrix = self.world_matrix(world, entity)?;
        Transform::from_matrix(&matrix).ok()
    }

    /// Cached world matrix stored in the `scene.WorldTransform` component.
    pub fn stored_world_matrix(&self, world: &World, entity: Entity) -> Option<Mat4> {
        world
            .component_bytes(entity, self.components.world_transform)
            .and_then(decode_world_matrix)
    }

    /// Recompute and store world transforms for `root` and its descendants.
    pub fn update_world_transforms(
        &mut self,
        world: &mut World,
        root: Entity,
    ) -> Result<usize, SceneError> {
        if !world.is_alive(root) {
            return Err(SceneError::CommitFailed(format!(
                "scene entity ({}) is no longer alive",
                root.index()
            )));
        }
        let root_local = self
            .local_transform(world, root)
            .and_then(|transform| transform.to_matrix().ok())
            .unwrap_or(Mat4::IDENTITY);
        let root_world = self
            .parent(world, root)
            .and_then(|parent| self.world_matrix(world, parent))
            .map(|parent_world| parent_world * root_local)
            .unwrap_or(root_local);
        let mut visited = BTreeSet::new();
        let mut stack = vec![(root, root_world)];
        let mut updates = Vec::new();
        while let Some((entity, world_matrix)) = stack.pop() {
            if !visited.insert(entity) {
                return Err(SceneError::InvalidTransform(format!(
                    "scene hierarchy cycle detected at entity {}",
                    entity.index()
                )));
            }
            updates.push((entity, world_matrix));
            let children = self.children(world, entity);
            for child in children.into_iter().rev() {
                let local = self
                    .local_transform(world, child)
                    .and_then(|transform| transform.to_matrix().ok())
                    .unwrap_or(Mat4::IDENTITY);
                stack.push((child, world_matrix * local));
            }
        }
        let mut buffer = CommandBuffer::new();
        for (entity, matrix) in &updates {
            buffer.set_component(
                *entity,
                ComponentValue::new(self.components.world_transform, encode_world_matrix(matrix)),
            );
        }
        let result = world.commit_one(&mut buffer);
        if !result.errors.is_empty() {
            return Err(SceneError::CommitFailed(format!("{:?}", result.errors)));
        }
        Ok(updates.len())
    }
}

struct FlatNode {
    key: String,
    node_type: String,
    parent: Option<usize>,
    order: u32,
    transform: Transform,
    world: Mat4,
    components: Vec<SceneComponent>,
}

fn collect_nodes(
    node: &SceneNode,
    parent: Option<usize>,
    order: u32,
    root_override: Option<Transform>,
    parent_world: Mat4,
    keys: &mut BTreeSet<String>,
    flat: &mut Vec<FlatNode>,
) -> Result<(), SceneError> {
    if !keys.insert(node.key.clone()) {
        return Err(SceneError::DuplicateKey(node.key.clone()));
    }
    let transform = if parent.is_none() {
        root_override.unwrap_or(node.transform)
    } else {
        node.transform
    };
    let local = transform
        .to_matrix()
        .map_err(|error| SceneError::InvalidTransform(error.to_string()))?;
    let world = parent_world * local;
    let index = flat.len();
    flat.push(FlatNode {
        key: node.key.clone(),
        node_type: node.node_type.clone(),
        parent,
        order,
        transform,
        world,
        components: node.components.clone(),
    });
    for (child_order, child) in node.children.iter().enumerate() {
        collect_nodes(
            child,
            Some(index),
            child_order as u32,
            None,
            world,
            keys,
            flat,
        )?;
    }
    Ok(())
}

fn node_meta_bytes(document_id: u64, key: &str, node_type: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(24);
    bytes.extend_from_slice(&document_id.to_ne_bytes());
    bytes.extend_from_slice(&stable_type_id(key).to_ne_bytes());
    bytes.extend_from_slice(&stable_type_id(node_type).to_ne_bytes());
    bytes
}

fn entity_bytes(entity: Entity) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8);
    bytes.extend_from_slice(&entity.index().to_ne_bytes());
    bytes.extend_from_slice(&entity.generation().to_ne_bytes());
    bytes
}

fn read_u64(bytes: &[u8]) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(bytes);
    u64::from_ne_bytes(raw)
}

impl From<RegistryError> for SceneError {
    fn from(error: RegistryError) -> Self {
        SceneError::InvalidDocument(error.to_string())
    }
}

impl From<resonate_ecs::EcsError> for SceneError {
    fn from(error: resonate_ecs::EcsError) -> Self {
        SceneError::InvalidDocument(error.to_string())
    }
}
