//! Cameras of a Mac, with AVFoundation. One is on only while somebody watches.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{mpsc::sync_channel, Arc},
    time::{Duration, Instant},
};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{define_class, msg_send, rc::Retained, runtime::{AnyObject, Bool, ProtocolObject}, AnyThread, DefinedClass};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceDiscoverySession, AVCaptureDeviceInput, AVCaptureDevicePosition,
    AVCaptureDeviceTypeBuiltInWideAngleCamera, AVCaptureOutput, AVCaptureSession, AVCaptureSessionPreset1280x720, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString};
use parking_lot::{Condvar, Mutex};

use super::{
    picture::Image,
    screen::{Capture, Source, SourceKind},
};

const FAILED: &str = "the camera can't be used";
const DENIED: &str = "allow DuskHope to use the camera in the System Settings";
/// Some take a while to wake up.
const PATIENCE: Duration = Duration::from_secs(5);

fn failed(e: impl std::fmt::Display) -> String {
    tracing::warn!("camera: {e}");
    FAILED.into()
}

fn devices() -> Vec<Retained<AVCaptureDevice>> {
    // The newer name of the second is not known before macOS 14, and stands for the same.
    #[allow(deprecated)]
    // SAFETY: constants of the framework, and a plain call into it.
    unsafe {
        let Some(video) = AVMediaTypeVideo else { return Vec::new() };
        let types = NSArray::from_slice(&[AVCaptureDeviceTypeBuiltInWideAngleCamera, objc2_av_foundation::AVCaptureDeviceTypeExternalUnknown]);
        let found = AVCaptureDeviceDiscoverySession::discoverySessionWithDeviceTypes_mediaType_position(&types, Some(video), AVCaptureDevicePosition::Unspecified);
        found.devices().to_vec()
    }
}

fn id(d: &AVCaptureDevice) -> u64 {
    let mut h = DefaultHasher::new();
    unsafe { d.uniqueID() }.to_string().hash(&mut h);
    h.finish() >> 1 // the largest ones are for tests
}

pub fn all() -> Vec<Source> {
    devices().iter().map(|d| Source { kind: SourceKind::Camera, name: unsafe { d.localizedName() }.to_string(), id: id(d) }).collect()
}

/// The system asks the user the first time, and this waits for the answer.
pub fn ask() -> Result<(), String> {
    let video = unsafe { AVMediaTypeVideo }.ok_or(FAILED)?;
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) } {
        AVAuthorizationStatus::Authorized => return Ok(()),
        AVAuthorizationStatus::NotDetermined => {}
        _ => return Err(DENIED.into()),
    }
    let (tx, rx) = sync_channel(1);
    let done = RcBlock::new(move |yes: Bool| _ = tx.try_send(yes.as_bool()));
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &done) };
    if rx.recv().map_err(failed)? { Ok(()) } else { Err(DENIED.into()) }
}

#[derive(Default)]
struct Last {
    image: Image,
    fresh: bool,
}

type Slot = Arc<(Mutex<Last>, Condvar)>;

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    #[ivars = Slot]
    struct Eye;

    unsafe impl NSObjectProtocol for Eye {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Eye {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn output(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            // SAFETY: the sample stays until we return.
            let Some(picture) = (unsafe { sample.image_buffer() }) else { return };
            let (last, news) = &**self.ivars();
            let mut last = last.lock();
            if copy(&picture, &mut last.image) {
                last.fresh = true;
                news.notify_all();
            }
        }
    }
);

fn copy(from: &CVPixelBuffer, to: &mut Image) -> bool {
    if CVPixelBufferGetPixelFormatType(from) != kCVPixelFormatType_32BGRA {
        return false;
    }
    // SAFETY: the pixels are only read, between locking and unlocking.
    unsafe {
        if CVPixelBufferLockBaseAddress(from, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return false;
        }
        let (width, height, row) = (CVPixelBufferGetWidth(from), CVPixelBufferGetHeight(from), CVPixelBufferGetBytesPerRow(from));
        let base = CVPixelBufferGetBaseAddress(from).cast::<u8>();
        let good = !base.is_null() && width > 0 && row >= width * 4;
        if good {
            to.resize(width, height);
            for (y, to) in to.bgra.chunks_exact_mut(width * 4).enumerate() {
                to.copy_from_slice(std::slice::from_raw_parts(base.add(y * row), width * 4));
            }
        }
        CVPixelBufferUnlockBaseAddress(from, CVPixelBufferLockFlags::ReadOnly);
        good
    }
}

struct Camera {
    session: Retained<AVCaptureSession>,
    _eye: Retained<Eye>,
    slot: Slot,
    came: Instant,
}

pub fn open(source: &Source) -> Result<Box<dyn Capture>, String> {
    let device = devices().into_iter().find(|d| id(d) == source.id).ok_or("the camera is not there any more")?;
    // SAFETY: plain calls into the framework with objects that live long enough.
    unsafe {
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(|e| failed(e.localizedDescription()))?;
        let session = AVCaptureSession::new();
        session.beginConfiguration();
        if !session.canAddInput(&input) {
            return Err(failed("no input"));
        }
        session.addInput(&input);
        if session.canSetSessionPreset(AVCaptureSessionPreset1280x720) {
            session.setSessionPreset(AVCaptureSessionPreset1280x720);
        }
        let output = AVCaptureVideoDataOutput::new();
        // Core Foundation's strings are Foundation's too.
        let key: &NSString = &*std::ptr::from_ref(kCVPixelBufferPixelFormatTypeKey).cast();
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let format: &AnyObject = &format;
        output.setVideoSettings(Some(&NSDictionary::from_slices(&[key], &[format])));
        output.setAlwaysDiscardsLateVideoFrames(true);
        let slot = Slot::default();
        let eye = Eye::alloc().set_ivars(slot.clone());
        let eye: Retained<Eye> = msg_send![super(eye), init];
        let queue = DispatchQueue::new("DuskHope camera", None);
        output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*eye)), Some(&queue));
        if !session.canAddOutput(&output) {
            return Err(failed("no output"));
        }
        session.addOutput(&output);
        session.commitConfiguration();
        session.startRunning();
        Ok(Box::new(Camera { session, _eye: eye, slot, came: Instant::now() }))
    }
}

impl Capture for Camera {
    fn grab(&mut self, image: &mut Image) -> Result<bool, String> {
        let (last, news) = &*self.slot;
        let mut last = last.lock();
        if last.image.width == 0 && !last.fresh {
            news.wait_for(&mut last, PATIENCE);
        }
        if !std::mem::take(&mut last.fresh) {
            // Unplugged, or another app has taken it.
            return if self.came.elapsed() > PATIENCE { Err(failed("no pictures")) } else { Ok(false) };
        }
        self.came = Instant::now();
        // The old one takes the next picture.
        std::mem::swap(image, &mut last.image);
        Ok(true)
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        unsafe { self.session.stopRunning() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_pictures_whose_rows_are_longer() {
        let mut made = std::ptr::null_mut();
        // SAFETY: a new buffer that is ours, and written to within its rows.
        let buffer = unsafe {
            objc2_core_video::CVPixelBufferCreate(None, 35, 3, kCVPixelFormatType_32BGRA, None, std::ptr::NonNull::from(&mut made));
            let buffer = objc2_core_foundation::CFRetained::from_raw(std::ptr::NonNull::new(made).unwrap());
            CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            let (base, row) = (CVPixelBufferGetBaseAddress(&buffer).cast::<u8>(), CVPixelBufferGetBytesPerRow(&buffer));
            assert!(row > 35 * 4, "the test needs some room at the end");
            (0..3 * row).for_each(|i| *base.add(i) = if i % row < 35 * 4 { (i / row * 50 + i % row % 4) as u8 } else { 255 });
            CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            buffer
        };
        let mut image = Image::default();
        assert!(copy(&buffer, &mut image));
        assert_eq!((image.width, image.height, image.bgra.len()), (35, 3, 35 * 3 * 4));
        assert!(image.bgra.iter().enumerate().all(|(i, b)| usize::from(*b) == i / 140 * 50 + i % 4));
    }

    #[test]
    #[ignore = "turns this computer's camera on, which has to be allowed"]
    fn sees_through_this_camera() {
        let camera = &all()[0];
        ask().unwrap();
        let (mut image, mut on) = (Image::default(), open(camera).unwrap());
        assert!(on.grab(&mut image).unwrap());
        println!("{}: {}×{}", camera.name, image.width, image.height);
    }
}
