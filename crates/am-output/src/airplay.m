// AVRoutePickerView on macOS routes an AVPlayer. Feed it the mix as a
// seekable Core Audio stream in memory. No HTTP server or temporary music files.
#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <AVKit/AVKit.h>
#import <AudioToolbox/CAFFile.h>

extern size_t am_airplay_render(uint64_t token, float *out, size_t frames);
extern void am_airplay_error(uint64_t token, const char *reason);

// AVFoundation probes the header and tail before asking for sequential PCM.
// A day leaves ample room for continuous playback. Year-long CAF assets can
// spend several seconds in the parser before requesting the first samples.
enum { Rate = 44100, Frame = 8, Chunk = 1024, History = Rate * Frame * 20 };
// Cover ordinary gaps in network decoding and a busy AppKit thread.
// Keep this inside the history window so backward range reads still work.
static const double ForwardSeconds = 3.5;
static const int64_t AudioBytes = (int64_t)Rate * Frame * 86400;

static NSData *header(void) {
    CAFFileHeader file = { CFSwapInt32HostToBig(kCAF_FileType), CFSwapInt16HostToBig(1), 0 };
    CAFChunkHeader desc = { CFSwapInt32HostToBig(kCAF_StreamDescriptionChunkID),
                            (int64_t)CFSwapInt64HostToBig(sizeof(CAFAudioDescription)) };
    CAFAudioDescription format = {
        .mFormatID = CFSwapInt32HostToBig(kAudioFormatLinearPCM),
        .mFormatFlags = CFSwapInt32HostToBig(kCAFLinearPCMFormatFlagIsFloat |
                                            kCAFLinearPCMFormatFlagIsLittleEndian),
        .mBytesPerPacket = CFSwapInt32HostToBig(Frame),
        .mFramesPerPacket = CFSwapInt32HostToBig(1),
        .mChannelsPerFrame = CFSwapInt32HostToBig(2),
        .mBitsPerChannel = CFSwapInt32HostToBig(32)
    };
    CFSwappedFloat64 rate = CFConvertDoubleHostToSwapped(Rate);
    memcpy(&format.mSampleRate, &rate, sizeof(rate));
    CAFChunkHeader data = { CFSwapInt32HostToBig(kCAF_AudioDataChunkID),
                            (int64_t)CFSwapInt64HostToBig(AudioBytes + 4) };
    NSMutableData *bytes = [NSMutableData dataWithBytes:&file length:sizeof(file)];
    [bytes appendBytes:&desc length:sizeof(desc)];
    [bytes appendBytes:&format length:sizeof(format)];
    [bytes appendBytes:&data length:sizeof(data)];
    [bytes increaseLengthBy:4]; // edit count
    return bytes;
}

@interface AMStream : NSObject <AVAssetResourceLoaderDelegate>
@property(nonatomic, weak) AVPlayer *player;
@property(nonatomic, strong) dispatch_queue_t queue;
@property(nonatomic, strong) dispatch_source_t timer;
@property(nonatomic, strong) NSMutableArray<AVAssetResourceLoadingRequest *> *pending;
@property(nonatomic, strong) NSData *prefix;
@property(nonatomic, strong) NSMutableData *ring;
@property(nonatomic) int64_t written;
@property(nonatomic) uint64_t token;
@property(nonatomic) NSTimeInterval lastProgress;
@property(nonatomic) NSTimeInterval lastTick;
@property(nonatomic) double lastTime;
@property(nonatomic) NSTimeInterval lastStartAttempt;
@property(nonatomic) BOOL playing;
@property(nonatomic) BOOL polling;
@property(nonatomic) double clock;
@property(nonatomic) BOOL waiting;
@property(nonatomic) BOOL discarded;
@end

@implementation AMStream

- (instancetype)init {
    if ((self = [super init])) {
        _queue = dispatch_queue_create("dev.apple-music-rust.audio.airplay",
            dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INITIATED, 0));
        _pending = [NSMutableArray array];
        _prefix = header();
        _ring = [NSMutableData dataWithLength:History];
        // Give the audio parser a small silent pre-roll so that it can prepare
        // the item while the speaker sheet is open, before the user confirms.
        _written = 128 * 1024;
    }
    return self;
}

- (void)dealloc {
    if (_timer) dispatch_source_cancel(_timer);
}

// Never call into AVPlayer on the resource loader queue. It can be
// waiting for this queue to supply the next bytes, even while pausing.
- (void)observePlayer {
    if (_polling) return;
    _polling = YES;
    uint64_t generation = _token;
    dispatch_async(dispatch_get_main_queue(), ^{
        AVPlayer *player = self.player;
        double time = CMTimeGetSeconds(player.currentTime);
        BOOL waiting = player.timeControlStatus == AVPlayerTimeControlStatusWaitingToPlayAtSpecifiedRate;
        NSError *error = player.currentItem.error ?: player.error;
        BOOL failed = player.status == AVPlayerStatusFailed || player.currentItem.status == AVPlayerItemStatusFailed;
        dispatch_async(self.queue, ^{
            self.polling = NO;
            if (self.token != generation) return;
            if (failed) {
                am_airplay_error(generation, error.localizedDescription.UTF8String ?: "Playback failed");
                self.token = 0;
                return;
            }
            self.waiting = waiting;
            if (isfinite(time) && time >= 0) self.clock = time;
        });
    });
}

- (void)pump {
    if (!_token) return;
    [self observePlayer];
    double time = _clock;
    // Keep the UI close to the playback clock. If a receiver needs extra
    // prebuffering before starting, grow the window only while the clock waits.
    NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
    if (time != _lastTime) {
        _lastTime = time;
        _lastTick = now;
    }
    // A receiver can request seconds of audio before the first clock tick.
    // Always get past the 128 KiB parser pre-roll, even with a frozen clock.
    // Allow more requests in bursts if AVFoundation is still buffering.
    double ahead = MIN(16.0, MAX(ForwardSeconds, (now - _lastTick) * 8.0));
    int64_t limit = (int64_t)((time + ahead) * Rate) * Frame;
    // A slow item replacement can consume the entire startup budget before
    // the first range request. Give the decoder time to replenish its ring
    // between bursts, and recheck the clock before pulling more audio.
    limit = MIN(limit, _written + Chunk * Frame * 3);
    for (AVAssetResourceLoadingRequest *request in [_pending copy]) {
        [self serve:request limit:limit];
    }
    // AVPlayer can wait indefinitely for a live mix to finish buffering.
    // Once the forward buffer is ready, start the waiting item. Check again on
    // the main thread so this cannot restart a paused or discarded stream.
    if (_written >= (time + ForwardSeconds - 0.1) * Rate * Frame && now - _lastTick > 0.25 &&
        now - _lastStartAttempt > 1.0 && _waiting) {
        _lastStartAttempt = now;
        dispatch_async(dispatch_get_main_queue(), ^{
            AVPlayer *player = self.player;
            if (self.playing && player.rate > 0 &&
                player.timeControlStatus == AVPlayerTimeControlStatusWaitingToPlayAtSpecifiedRate) {
                [player playImmediatelyAtRate:1];
            }
        });
    }
    if (NSProcessInfo.processInfo.systemUptime - _lastProgress > 20) {
        am_airplay_error(_token, "The receiver stalled. Select it under Sound in Control Center and choose Use Mac Route.");
        _token = 0;
    }
}

// Runs only on the loader queue. Repeated range reads use cached samples
// instead of advancing the mixer twice.
- (void)serve:(AVAssetResourceLoadingRequest *)request limit:(int64_t)limit {
    AVAssetResourceLoadingDataRequest *data = request.dataRequest;
    if (request.cancelled || request.finished) {
        [_pending removeObject:request];
        return;
    }
    int64_t start = _prefix.length;
    int64_t size = start + AudioBytes;
    int64_t end = data.requestsAllDataToEndOfResource ? size :
                  MIN(size, data.requestedOffset + data.requestedLength);
    while (data.currentOffset < end) {
        int64_t offset = data.currentOffset;
        int64_t count = MIN(end - offset, Chunk * Frame);
        if (offset < start) {
            [data respondWithData:[_prefix subdataWithRange:NSMakeRange(offset, MIN(count, start-offset))]];
        } else if (offset > start + _written + History) {
            // Format sniffers probe distant offsets, including the end of
            // the asset. Never advance the song for those speculative reads.
            if (offset - data.requestedOffset >= 128 * 1024) return;
            [data respondWithData:[NSMutableData dataWithLength:count]];
        } else {
            int64_t pos = offset - start;
            if (pos < _written - History) {
                [request finishLoadingWithError:[NSError errorWithDomain:NSURLErrorDomain
                     code:NSURLErrorCannotDecodeContentData userInfo:nil]];
                [_pending removeObject:request];
                return;
            }
            while (pos >= _written) {
                if (!_token || _written >= limit) return;
                size_t index = _written % History;
                size_t frames = MIN((History-index)/Frame, Chunk);
                float *dst = (float *)((uint8_t *)_ring.mutableBytes + index);
                // Unlike a hardware callback we can wait for a temporarily
                // empty decoder. Never commit synthetic silence to the cache.
                frames = am_airplay_render(_token, dst, frames);
                if (!frames) return;
                _written += frames * Frame;
                _lastProgress = NSProcessInfo.processInfo.systemUptime;
            }
            int64_t index = pos % History;
            count = MIN(count, MIN(_written - pos, History - index));
            [data respondWithData:[_ring subdataWithRange:NSMakeRange(index, count)]];
        }
        if (data.currentOffset <= offset) return;
    }
    [request finishLoading];
    [_pending removeObject:request];
}

- (BOOL)resourceLoader:(AVAssetResourceLoader *)loader
    shouldWaitForLoadingOfRequestedResource:(AVAssetResourceLoadingRequest *)request {
    if (_discarded) {
        [request finishLoadingWithError:[NSError errorWithDomain:NSURLErrorDomain
                                                           code:NSURLErrorCancelled userInfo:nil]];
        return YES;
    }
    AVAssetResourceLoadingContentInformationRequest *info = request.contentInformationRequest;
    info.contentType = @"com.apple.coreaudio-format";
    info.contentLength = _prefix.length + AudioBytes;
    info.byteRangeAccessSupported = YES;
    if (!request.dataRequest) {
        [request finishLoading];
    } else {
        [_pending addObject:request];
        [self serve:request limit:0];
        [self pump];
    }
    return YES;
}

- (void)resourceLoader:(AVAssetResourceLoader *)loader
    didCancelLoadingRequest:(AVAssetResourceLoadingRequest *)request {
    [_pending removeObject:request];
}

- (void)run:(uint64_t)token {
    self.playing = token != 0;
    dispatch_async(_queue, ^{
        self.token = token;
        self.lastTick = self.lastProgress = NSProcessInfo.processInfo.systemUptime;
        if (token && !self.timer) {
            __weak AMStream *weak = self;
            self.timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, self.queue);
            dispatch_source_set_timer(self.timer, DISPATCH_TIME_NOW, 20*NSEC_PER_MSEC, 3*NSEC_PER_MSEC);
            dispatch_source_set_event_handler(self.timer, ^{ [weak pump]; });
            dispatch_resume(self.timer);
        } else if (!token && self.timer) {
            dispatch_source_cancel(self.timer);
            self.timer = nil;
        }
    });
}

// A paused item keeps its outstanding reads for resume. A discarded item
// cannot supply any more bytes. Leaving those requests open can block the
// next item's first read until AVFoundation times out, even on a new URL.
- (void)discard {
    [self run:0];
    dispatch_async(_queue, ^{
        self.discarded = YES;
        NSError *cancelled = [NSError errorWithDomain:NSURLErrorDomain
                                                code:NSURLErrorCancelled userInfo:nil];
        for (AVAssetResourceLoadingRequest *request in [self.pending copy]) {
            if (!request.cancelled && !request.finished) [request finishLoadingWithError:cancelled];
        }
        [self.pending removeAllObjects];
    });
}
@end

// The picker and the playing item must share a player for the entire session.
// UI and transport changes are serialized on AppKit's main queue.
static AVPlayer *player;
static AMStream *stream;
// Keep AVKit's route owner alive even after the sheet has closed.
static AVRoutePickerView *picker;
static uint64_t owner;

static void prepare(void) {
    if (!player) {
        player = [[AVPlayer alloc] init];
        player.allowsExternalPlayback = YES;
        player.automaticallyWaitsToMinimizeStalling = YES;
    }
    if (stream) return;
    stream = [[AMStream alloc] init];
    // Each stream has its own byte offsets and range cache. Reusing a URL
    // after a seek lets AVFoundation reuse ranges from the previous mix.
    NSURL *url = [NSURL URLWithString:[NSString stringWithFormat:@"am-airplay://local/%@.caf", NSUUID.UUID.UUIDString]];
    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:nil];
    [asset.resourceLoader setDelegate:stream queue:stream.queue];
    AVPlayerItem *item = [AVPlayerItem playerItemWithAsset:asset];
    item.preferredForwardBufferDuration = ForwardSeconds;
    stream.player = player;
    [player replaceCurrentItemWithPlayerItem:item];
}

void am_airplay_start(uint64_t token) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!player) {
            am_airplay_error(token, "Open the AirPlay picker to choose a speaker.");
            return;
        }
        prepare();
        owner = token;
        [stream run:token];
        [player play];
    });
}

void am_airplay_pause(uint64_t token) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (owner != token) return;
        [stream run:0];
        [player pause];
    });
}

static void discardItem(void) {
    [stream discard];
    [player pause];
    [player replaceCurrentItemWithPlayerItem:nil];
    stream = nil;
    owner = 0;
}

// A seek, explicit track replacement, or stop must not replay samples from
// the previous timeline. Keep the player itself so AVKit keeps the route.
void am_airplay_discard(uint64_t token, bool resume) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (owner != token) return;
        discardItem();
        if (resume) {
            prepare();
            owner = token;
            [stream run:token];
            [player play];
        }
    });
}

static void closePlayer(void) {
    discardItem();
    picker.player = nil;
    picker = nil;
    player = nil;
}

void am_airplay_close(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ closePlayer(); });
}

// Leave the current output alone until the user explicitly switches. The
// native picker handles discovery, pairing codes and receiver selection.
void am_airplay_choose(int mode, void *context, void (*finish)(void *, int)) {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSWindow *window = NSApp.mainWindow ?: NSApp.keyWindow;
        if (!window || window.attachedSheet) {
            finish(context, -1);
            return;
        }
        prepare();
        NSAlert *sheet = [NSAlert new];
        sheet.messageText = @"AirPlay";
        sheet.icon = [NSImage imageWithSystemSymbolName:@"airplayaudio" accessibilityDescription:@"AirPlay"];
        BOOL active = mode != 0;
        sheet.informativeText = @"For Soundjam only, pick a speaker below and click Use Picker.\n\nIf the speaker stays silent, select it in Control Center → Sound, then click Use Mac Route. That route also carries other Mac audio.";
        if (!picker) {
            picker = [[AVRoutePickerView alloc] initWithFrame:NSMakeRect(0, 0, 260, 42)];
            picker.player = player;
            picker.routePickerButtonBordered = YES;
            picker.toolTip = @"Choose an AirPlay speaker or TV";
        }
        [picker removeFromSuperview];
        sheet.accessoryView = picker;
        [sheet addButtonWithTitle:mode == 1 ? @"Done" : @"Use Picker"];
        [sheet addButtonWithTitle:@"Use Mac Route"];
        if (active) [sheet addButtonWithTitle:@"Restore Previous Output"];
        [sheet addButtonWithTitle:@"Cancel"].keyEquivalent = @"\033";
        [sheet beginSheetModalForWindow:window completionHandler:^(NSModalResponse response) {
            if (response == NSAlertFirstButtonReturn) {
                finish(context, 1);
            } else if (response == NSAlertSecondButtonReturn) {
                if (mode != 1) closePlayer();
                finish(context, 3);
            } else if (active && response == NSAlertThirdButtonReturn) {
                finish(context, 0);
            } else {
                if (mode != 1) closePlayer();
                finish(context, 2);
            }
        }];
    });
}
