//! Basic geometry primitives
//!
//! Axis-aligned box, sphere, and ray using engine-convention f32 vectors.

use crate::MathError;
use crate::vector::Vec3;

/// Axis-aligned bounding box.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    #[inline]
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    /// Build a bounding box from points; an empty slice returns a zero-sized box at the origin.
    pub fn from_points(points: &[Vec3]) -> Self {
        let Some(first) = points.first().copied() else {
            return Self::new(Vec3::ZERO, Vec3::ZERO);
        };
        let mut min = first;
        let mut max = first;
        for &p in &points[1..] {
            min = min.min(p);
            max = max.max(p);
        }
        Self::new(min, max)
    }

    #[inline]
    pub fn center(self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    #[inline]
    pub fn extents(self) -> Vec3 {
        self.max - self.min
    }

    #[inline]
    pub fn is_valid(self) -> bool {
        self.min.is_finite()
            && self.max.is_finite()
            && self.min.x <= self.max.x
            && self.min.y <= self.max.y
            && self.min.z <= self.max.z
    }

    #[inline]
    pub fn contains(self, p: Vec3) -> bool {
        p.x >= self.min.x
            && p.x <= self.max.x
            && p.y >= self.min.y
            && p.y <= self.max.y
            && p.z >= self.min.z
            && p.z <= self.max.z
    }

    #[inline]
    pub fn intersects(self, other: Self) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
            && self.min.z <= other.max.z
            && self.max.z >= other.min.z
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        Self::new(self.min.min(other.min), self.max.max(other.max))
    }
}

/// Sphere.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sphere {
    pub center: Vec3,
    pub radius: f32,
}

impl Sphere {
    #[inline]
    pub const fn new(center: Vec3, radius: f32) -> Self {
        Self { center, radius }
    }

    #[inline]
    pub fn contains(self, p: Vec3) -> bool {
        (p - self.center).length_squared() <= self.radius * self.radius
    }
}

/// Ray with a unit `direction`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

impl Ray {
    /// Create a ray from an origin and direction; the direction is normalized.
    pub fn new(origin: Vec3, direction: Vec3) -> Result<Self, MathError> {
        if !origin.is_finite() {
            return Err(MathError::NonFinite);
        }
        let direction = direction.normalize()?;
        Ok(Self { origin, direction })
    }

    #[inline]
    pub fn point_at(self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aabb_basics() {
        let a = Aabb::from_points(&[
            Vec3::new(-1.0, 2.0, 0.0),
            Vec3::new(3.0, -2.0, 5.0),
            Vec3::new(1.0, 0.0, 1.0),
        ]);
        assert_eq!(a.min, Vec3::new(-1.0, -2.0, 0.0));
        assert_eq!(a.max, Vec3::new(3.0, 2.0, 5.0));
        assert!(a.is_valid());
        assert!(a.contains(Vec3::new(0.0, 0.0, 1.0)));
        assert!(!a.contains(Vec3::new(4.0, 0.0, 0.0)));
        assert!(a.intersects(Aabb::new(
            Vec3::new(2.0, 1.0, 4.0),
            Vec3::new(6.0, 3.0, 8.0)
        )));
        assert!(!a.intersects(Aabb::new(
            Vec3::new(4.0, 0.0, 0.0),
            Vec3::new(5.0, 1.0, 1.0)
        )));
        assert_eq!(a.center(), Vec3::new(1.0, 0.0, 2.5));
    }

    #[test]
    fn ray_normalizes_direction() {
        let r = Ray::new(Vec3::ZERO, Vec3::new(3.0, 4.0, 0.0)).unwrap();
        assert!((r.direction.length() - 1.0).abs() < 1e-6);
        assert_eq!(Ray::new(Vec3::ZERO, Vec3::ZERO), Err(MathError::Degenerate));
    }
}
