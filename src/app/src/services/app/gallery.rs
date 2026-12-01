use super::AppServices;
use crate::types::{GalleryPage, GalleryTile, PaginatedResponse};
use anyhow::{Context, Result};

impl AppServices {
    /// One page of the colour gallery, ordered by hue. Only media whose palette
    /// has been analysed appears: a tile with no stored hue cannot be sorted and
    /// would sit at the end of an otherwise ordered spectrum.
    pub fn gallery_page(&self, offset: usize, limit: usize) -> Result<GalleryPage> {
        let (items, total) = self
            .db
            .gallery_page(offset, limit)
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
            })
            .collect();
        Ok(PaginatedResponse::new(tiles, total, offset, limit))
    }
}
