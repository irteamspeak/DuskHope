//! With ScreenCaptureKit, which has sound since macOS 13.

use std::{ptr::NonNull, sync::mpsc::sync_channel, time::Duration};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{define_class, msg_send, rc::Retained, runtime::ProtocolObject, AnyThread, DefinedClass};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMBlockBuffer, CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamOutput, SCStreamOutputType};
use parking_lot::Mutex;

use super::{Heard, Listening, FAILED};

const PATIENCE: Duration = Duration::from_secs(5);

pub fn possible() -> bool {
    objc2::available!(macos = 13.0)
}

fn failed(e: impl std::fmt::Display) -> String {
    tracing::warn!("sound of the computer: {e}");
    FAILED.into()
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    #[ivars = Mutex<Heard>]
    struct Ear;

    unsafe impl NSObjectProtocol for Ear {}

    unsafe impl SCStreamOutput for Ear {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Audio {
                return;
            }
            // SAFETY: the sample is whole and stays until we return.
            if let Some(sound) = unsafe { interleaved(sample) } {
                (self.ivars().lock())(&sound);
            }
        }
    }
);

/// Room for the list of two channels, which come one after the other.
#[repr(C)]
struct Two {
    list: AudioBufferList,
    second: AudioBuffer,
}

unsafe fn interleaved(sample: &CMSampleBuffer) -> Option<Vec<f32>> {
    let mut two: Two = unsafe { std::mem::zeroed() };
    let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
    let status = unsafe {
        sample.audio_buffer_list_with_retained_block_buffer(std::ptr::null_mut(), (&raw mut two).cast(), size_of::<Two>(), None, None, 0, &mut block)
    };
    // It owns the memory that the list points to.
    let _block = NonNull::new(block).map(|b| unsafe { CFRetained::from_raw(b) });
    if status != 0 {
        return None;
    }
    let floats = |b: &AudioBuffer| {
        if b.mData.is_null() {
            return &[][..];
        }
        unsafe { std::slice::from_raw_parts(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4) }
    };
    let first = &two.list.mBuffers[0];
    Some(match (two.list.mNumberBuffers, first.mNumberChannels) {
        (2, 1) => floats(first).iter().zip(floats(&two.second)).flat_map(|(l, r)| [*l, *r]).collect(),
        (1, 2) => floats(first).to_vec(),
        (1, 1) => floats(first).iter().flat_map(|s| [*s, *s]).collect(),
        _ => return None,
    })
}

struct Stream {
    stream: Retained<SCStream>,
    _ear: Retained<Ear>,
}

impl Listening for Stream {}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

fn content() -> Result<Retained<SCShareableContent>, String> {
    struct Moved(Retained<SCShareableContent>);
    // SAFETY: it never changes, and only one thread has it.
    unsafe impl Send for Moved {}
    let (tx, rx) = sync_channel(1);
    let done = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        let error = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
        let _ = tx.try_send(unsafe { Retained::retain(content) }.map(Moved).ok_or(error.unwrap_or_default()));
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    rx.recv_timeout(PATIENCE).map_err(failed)?.map(|c| c.0).map_err(failed)
}

pub fn listen(heard: Heard) -> Result<Box<dyn Listening>, String> {
    if !possible() {
        return Err(FAILED.into());
    }
    let content = content()?;
    // SAFETY: plain calls into the framework with objects that live long enough.
    unsafe {
        // The sound is that of all apps, whichever display it is.
        let display = content.displays().firstObject().ok_or_else(|| failed("no display"))?;
        let filter = SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &NSArray::new());
        let config = SCStreamConfiguration::new();
        config.setCapturesAudio(true);
        config.setExcludesCurrentProcessAudio(true);
        config.setSampleRate(48_000);
        config.setChannelCount(2);
        // There are always pictures too: as few and small ones as possible.
        config.setWidth(2);
        config.setHeight(2);
        config.setMinimumFrameInterval(CMTime::new(1, 1));
        let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, None);
        let ear = Ear::alloc().set_ivars(Mutex::new(heard));
        let ear: Retained<Ear> = msg_send![super(ear), init];
        let queue = DispatchQueue::new("DuskHope sound", None);
        for kind in [SCStreamOutputType::Audio, SCStreamOutputType::Screen] {
            let output = ProtocolObject::from_ref(&*ear);
            stream.addStreamOutput_type_sampleHandlerQueue_error(output, kind, Some(&queue)).map_err(|e| failed(e.localizedDescription()))?;
        }
        let (tx, rx) = sync_channel(1);
        let started = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.try_send(error.as_ref().map(|e| e.localizedDescription().to_string()));
        });
        stream.startCaptureWithCompletionHandler(Some(&started));
        let stream = Stream { stream, _ear: ear };
        match rx.recv_timeout(PATIENCE).map_err(failed)? {
            Some(e) => Err(failed(e)),
            None => Ok(Box::new(stream)),
        }
    }
}
