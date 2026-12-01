use super::AppServices;
use crate::types::{GalleryOrder, GallerySnapshot, GalleryTile};
use anyhow::{Context, Result};

impl AppServices {
    /// The whole colour wall in one read: chromatic tiles by hue, then neutral
    /// tiles by lightness. Each tile carries the post it belongs to, because a
    /// tile click opens that post and its media, not a feed row.
    pub fn gallery(&self, order: GalleryOrder) -> Result<GallerySnapshot> {
        let (items, chromatic) = self
            .db
            .gallery_snapshot(order)
            .context("failed to read the colour gallery")?;
        let tiles = items
            .into_iter()
            .map(|item| GalleryTile {
                media_id: item.media_id,
                bookmark_id: item.bookmark_id,
                display_url: item.display_url,
                media_type: item.media_type,
                alt: item.alt,
                width: item.width,
                height: item.height,
                hue: item.hue,
                chroma: item.chroma,
                lightness: item.lightness,
                handle: item.handle,
                tweeted_at: item.tweeted_at,
            })
            .collect();
        Ok(GallerySnapshot { tiles, chromatic })
    }
}
