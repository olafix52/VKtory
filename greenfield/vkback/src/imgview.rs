//! Image views: the view cache, made per `ViewKey` (aspect, components and minimum LOD included),
//! and the 1x1 stand-ins of null views (moved out of lib.rs, 2026-11-27).

use crate::*;

/// Cached `vk::ImageView` and its `vkGetDescriptorEXT` bytes for SRV (binding 0) and UAV
/// (binding 1).
///
/// Reference (`victory-gpu` `HostHeap::make_at`, `descriptor/host.rs`) & invalidation rules
/// (`AGENTS.md` rule 17): the descriptor blob depends solely on `(binding, view)` because the
/// image layout (`VK_IMAGE_LAYOUT_GENERAL`) and `dsz[0..2]` are fixed for the device lifetime.
/// Entries are invalidated alongside the `vk::ImageView` on every image/twin retirement path via
/// `take_views` (destroy/supersede, source-gone, idle sweep, level replacement) and in `Drop`.
pub(crate) struct CachedView {
    pub(crate) view: vk::ImageView,
    blobs: [Option<Blob>; 2],
}

impl CachedView {
    #[inline]
    pub(crate) fn new(view: vk::ImageView) -> Self {
        Self { view, blobs: [None, None] }
    }

    #[inline]
    pub(crate) fn blob_for(&mut self, binding: u32, make: impl FnOnce(vk::ImageView) -> Blob) -> Blob {
        let slot = &mut self.blobs[usize::from(binding != 0)];
        if let Some(blob) = *slot {
            return blob;
        }
        let blob = make(self.view);
        *slot = Some(blob);
        blob
    }
}

pub(crate) fn img_blob_with(dbx: &ash::ext::descriptor_buffer::Device, dsz: &[u64; 7], binding: u32, view: vk::ImageView) -> Blob {
    let (ty, sz) = if binding == 0 { (vk::DescriptorType::SAMPLED_IMAGE, dsz[0]) } else { (vk::DescriptorType::STORAGE_IMAGE, dsz[1]) };
    let info = vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::GENERAL);
    let mut out = Blob::new(sz);
    let g = if binding == 0 {
        vk::DescriptorGetInfoEXT::default().ty(ty).data(vk::DescriptorDataEXT { p_sampled_image: &info })
    } else {
        vk::DescriptorGetInfoEXT::default().ty(ty).data(vk::DescriptorDataEXT { p_storage_image: &info })
    };
    // SAFETY: dbx is alive for the device, g points to stack-live info, and out holds the descriptor size from dsz.
    unsafe { dbx.get_descriptor(&g, &mut out) };
    out
}

impl VulkanBackend {
    pub(crate) fn view_for(&mut self, key: ViewKey, depth: bool, binding: u32) -> Result<Blob, String> {
        if let Some(c) = self.views.get_mut(&key) {
            return Ok(c.blob_for(binding, |v| img_blob_with(&self.dbx, &self.dsz, binding, v)));
        }
        // The depth plane, or the stencil plane for a stencil view (`viewdesc::components`).
        let aspect = match (depth, key.comps & viewdesc::STENCIL_ASPECT != 0) {
            (true, true) => vk::ImageAspectFlags::STENCIL,
            (true, false) => vk::ImageAspectFlags::DEPTH,
            _ => vk::ImageAspectFlags::COLOR,
        };
        let mut ci = vk::ImageViewCreateInfo::default().image(key.image).view_type(key.ty).format(key.fmt).components(viewdesc::mapping(key.comps)).subresource_range(
            vk::ImageSubresourceRange::default().aspect_mask(aspect).base_mip_level(key.mip).level_count(key.mips).base_array_layer(key.layer).layer_count(key.layers),
        );
        // A view in a format the image's usage does not all apply to (an R9G9B9E5 view of an
        // R32_UINT storage texture, `alias_at`): sampled only.
        let feats = unsafe { self.d.instance.get_physical_device_format_properties(self.d.phys, key.fmt) }.optimal_tiling_features;
        let mut usage = vk::ImageViewUsageCreateInfo::default().usage(vk::ImageUsageFlags::SAMPLED);
        if !depth && !feats.contains(vk::FormatFeatureFlags::STORAGE_IMAGE) {
            ci = ci.push_next(&mut usage);
        }
        let mut min_lod = vk::ImageViewMinLodCreateInfoEXT::default().min_lod(f32::from_bits(key.min_lod));
        if key.min_lod != 0 {
            ci = ci.push_next(&mut min_lod);
        }
        let v = unsafe { self.d.dev.create_image_view(&ci, None) }.map_err(|e| format!("create_image_view {key:?}: {e}"))?;
        let mut c = CachedView::new(v);
        let blob = c.blob_for(binding, |v| img_blob_with(&self.dbx, &self.dsz, binding, v));
        self.views.insert(key, c);
        self.views_of.entry(key.image).or_default().push(key);
        Ok(blob)
    }

    /// Takes the views made of `image` out of the view cache (to retire them with it), and its in-place
    /// layout record (a later image may get the same handle).
    pub(crate) fn take_views(&mut self, image: vk::Image) -> Vec<vk::ImageView> {
        self.tex_in_place.layouts.remove(&image);
        self.views_of.remove(&image).unwrap_or_default().iter().filter_map(|k| self.views.remove(k).map(|c| c.view)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk::Handle;

    #[test]
    fn cached_view_caches_srv_and_uav_blobs_independently() {
        let view = vk::ImageView::from_raw(0x1234);
        let mut cached = CachedView::new(view);
        assert_eq!(cached.view, view);

        let mut srv_calls = 0usize;
        let mut uav_calls = 0usize;
        let srv_bytes = [0x11u8; 32];
        let uav_bytes = [0x22u8; 32];

        let b0 = cached.blob_for(0, |v| {
            assert_eq!(v, view);
            srv_calls += 1;
            let mut b = Blob::new(32);
            b.copy_from_slice(&srv_bytes);
            b
        });
        let b0_again = cached.blob_for(0, |_| {
            srv_calls += 1;
            Blob::new(32)
        });
        assert_eq!(srv_calls, 1);
        assert_eq!(&*b0, &srv_bytes);
        assert_eq!(&*b0_again, &srv_bytes);

        let b1 = cached.blob_for(1, |v| {
            assert_eq!(v, view);
            uav_calls += 1;
            let mut b = Blob::new(32);
            b.copy_from_slice(&uav_bytes);
            b
        });
        let b1_again = cached.blob_for(1, |_| {
            uav_calls += 1;
            Blob::new(32)
        });
        assert_eq!(uav_calls, 1);
        assert_eq!(&*b1, &uav_bytes);
        assert_eq!(&*b1_again, &uav_bytes);
        // SRV slot stays intact after UAV fill.
        assert_eq!(&*cached.blob_for(0, |_| unreachable!()), &srv_bytes);
    }
}
