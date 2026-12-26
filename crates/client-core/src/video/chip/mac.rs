//! With VideoToolbox.

use std::{ffi::c_void, ptr::NonNull};

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{kCMSampleAttachmentKey_NotSync, kCMTimeInvalid, kCMVideoCodecType_H264, CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetH264ParameterSetAtIndex};
use objc2_core_video::{
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_video_toolbox::*;
use parking_lot::Mutex;

use super::{with_start_codes, Chip, Coded, Planes};

fn check(status: i32, what: &str) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("{what}: {status}")) }
}

/// What it made of the last picture.
type Out = Mutex<Option<Result<Coded, String>>>;

struct Toolbox {
    session: CFRetained<VTCompressionSession>,
    /// The session writes here until it is invalidated.
    out: Box<Out>,
    kbps: u32,
}

unsafe extern "C-unwind" fn made(out: *mut c_void, _: *mut c_void, status: i32, _: VTEncodeInfoFlags, sample: *mut CMSampleBuffer) {
    // SAFETY: that is what we gave to the session, and it lives longer.
    let out = unsafe { &*out.cast::<Out>() };
    if status != 0 {
        *out.lock() = Some(Err(format!("a picture failed: {status}")));
    } else if let Some(sample) = unsafe { sample.as_ref() } {
        *out.lock() = Some(unsafe { read(sample) });
    }
}

unsafe fn read(sample: &CMSampleBuffer) -> Result<Coded, String> {
    let key = unsafe { sample.sample_attachments_array(false) }.is_none_or(|all| {
        if all.count() == 0 {
            return true;
        }
        let first = unsafe { &*all.value_at_index(0).cast::<CFDictionary>() };
        let not = unsafe { first.value((&raw const *kCMSampleAttachmentKey_NotSync).cast()) };
        // SAFETY: its value is a boolean.
        !unsafe { not.cast::<CFBoolean>().as_ref() }.is_some_and(CFBoolean::as_bool)
    });
    let format = unsafe { sample.format_description() }.ok_or("no format")?;
    let mut picture = Vec::new();
    let (mut count, mut length) = (0, 0);
    let mut at = 0;
    loop {
        let (mut set, mut size) = (std::ptr::null(), 0);
        let status = unsafe { CMVideoFormatDescriptionGetH264ParameterSetAtIndex(&format, at, &mut set, &mut size, &mut count, &mut length) };
        check(status, "parameters")?;
        // Whoever begins to watch needs them, so they come with each whole picture.
        if !key {
            break;
        }
        picture.extend_from_slice(&[0, 0, 0, 1]);
        picture.extend_from_slice(unsafe { std::slice::from_raw_parts(set, size) });
        at += 1;
        if at >= count {
            break;
        }
    }
    let block = unsafe { sample.data_buffer() }.ok_or("no data")?;
    let mut data = vec![0u8; unsafe { block.data_length() }];
    if let Some(to) = NonNull::new(data.as_mut_ptr()) {
        check(unsafe { block.copy_data_bytes(0, data.len(), to.cast()) }, "data")?;
    }
    with_start_codes(&data, usize::try_from(length).unwrap_or(4), &mut picture)?;
    Ok((picture, key))
}

pub fn open((width, height): (usize, usize), kbps: u32, fps: u32) -> Result<Box<dyn Chip>, String> {
    let yes = CFBoolean::new(true);
    let out = Box::new(Out::default());
    let mut session = std::ptr::null_mut();
    let session = unsafe {
        let card = CFDictionary::<CFString, CFType>::from_slices(
            &[kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, kVTVideoEncoderSpecification_EnableLowLatencyRateControl],
            &[yes, yes],
        );
        let to = (&raw const *out).cast_mut().cast();
        let status = VTCompressionSession::create(None, width as i32, height as i32, kCMVideoCodecType_H264, Some(card.as_opaque()), None, None, Some(made), to, NonNull::from(&mut session));
        check(status, "no session")?;
        CFRetained::from_raw(NonNull::new(session).ok_or("no session")?)
    };
    let mut chip = Toolbox { session, out, kbps: 0 };
    unsafe {
        chip.set(kVTCompressionPropertyKey_RealTime, yes)?;
        chip.set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel)?;
        chip.set(kVTCompressionPropertyKey_AllowFrameReordering, CFBoolean::new(false))?;
        chip.set(kVTCompressionPropertyKey_ExpectedFrameRate, &CFNumber::new_i32(fps as i32))?;
        // Only when we ask for one.
        chip.set(kVTCompressionPropertyKey_MaxKeyFrameInterval, &CFNumber::new_i32(i32::MAX))?;
        // Above, text can't be read. Only since macOS 12.
        if let Err(e) = chip.set(kVTCompressionPropertyKey_MaxAllowedFrameQP, &CFNumber::new_i32(42)) {
            tracing::debug!("{e}");
        }
    }
    chip.rate(kbps)?;
    Ok(Box::new(chip))
}

impl Toolbox {
    fn set(&self, key: &CFString, value: &CFType) -> Result<(), String> {
        check(unsafe { VTSessionSetProperty(&self.session, key, Some(value)) }, &format!("{key} not set"))
    }

    fn rate(&mut self, kbps: u32) -> Result<(), String> {
        if kbps != self.kbps {
            self.set(unsafe { kVTCompressionPropertyKey_AverageBitRate }, &CFNumber::new_i32(kbps as i32 * 1000))?;
            self.kbps = kbps;
        }
        Ok(())
    }
}

fn picture(p: Planes) -> Result<CFRetained<CVPixelBuffer>, String> {
    let (width, height) = p.size;
    let mut buffer = std::ptr::null_mut();
    unsafe {
        // In memory that the card sees too.
        let shared = CFDictionary::<CFString, CFType>::empty();
        let how = CFDictionary::<CFString, CFType>::from_slices(&[kCVPixelBufferIOSurfacePropertiesKey], &[shared.as_ref()]);
        let status = CVPixelBufferCreate(None, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, Some(how.as_opaque()), NonNull::from(&mut buffer));
        check(status, "no buffer")?;
        let buffer = CFRetained::from_raw(NonNull::new(buffer).ok_or("no buffer")?);
        check(CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0)), "locked")?;
        let plane = |i: usize, rows: usize| {
            let row = CVPixelBufferGetBytesPerRowOfPlane(&buffer, i);
            // SAFETY: as many rows of that length are there, while it is locked.
            (std::slice::from_raw_parts_mut(CVPixelBufferGetBaseAddressOfPlane(&buffer, i).cast::<u8>(), row * rows), row)
        };
        let ((y, y_row), (uv, uv_row)) = (plane(0, height), plane(1, height / 2));
        p.nv12(y, y_row, uv, uv_row);
        check(CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0)), "locked")?;
        Ok(buffer)
    }
}

impl Chip for Toolbox {
    fn encode(&mut self, p: Planes, ms: u64, key: bool, kbps: u32) -> Result<Option<Coded>, String> {
        self.rate(kbps)?;
        let buffer = picture(p)?;
        *self.out.lock() = None;
        unsafe {
            let whole = key.then(|| CFDictionary::<CFString, CFType>::from_slices(&[kVTEncodeFrameOptionKey_ForceKeyFrame], &[CFBoolean::new(true)]));
            let how = whole.as_deref().map(CFDictionary::as_opaque);
            let status = self.session.encode_frame(&buffer, CMTime::new(ms as i64, 1000), kCMTimeInvalid, how, std::ptr::null_mut(), std::ptr::null_mut());
            check(status, "not encoded")?;
            // Until it called us.
            check(self.session.complete_frames(kCMTimeInvalid), "not finished")?;
        }
        self.out.lock().take().transpose()
    }
}

impl Drop for Toolbox {
    fn drop(&mut self) {
        // SAFETY: nobody else uses it. Afterwards it calls us no more.
        unsafe { self.session.invalidate() };
    }
}
