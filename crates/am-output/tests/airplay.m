// Run on a Mac with an audio output. Compile with clang -fobjc-arc -framework AppKit -framework AVKit
// -framework AVFoundation -framework CoreMedia -framework Foundation -framework MediaToolbox
// crates/am-output/tests/airplay.m -o /tmp/airplay-test && /tmp/airplay-test
// Uses a muted AVPlayer and fixed test samples. No account or receiver needed.
#import "../src/airplay.m"
#include <stdatomic.h>
#import <MediaToolbox/MediaToolbox.h>

static _Atomic size_t frames;
static _Atomic bool failed;
static unsigned routeChanges;
static int lastRoute;
void am_airplay_route(int state) {
    routeChanges++;
    lastRoute = state;
}

static _Atomic bool interrupted;
static _Atomic unsigned attempts;
size_t am_airplay_render(uint64_t token, float *out, size_t count) {
    // Simulate startup buffering, then a decoder returning partial chunks.
    if (interrupted) return 0;
    unsigned attempt = attempts++;
    if (attempt < 6) return 0;
    if (attempt % 7 == 0 && count > 1) count /= 2;
    for (size_t i = 0; i < count; i++) {
        out[i*2] = 0.125f;
        out[i*2+1] = -0.25f;
    }
    frames += count;
    return count;
}

void am_airplay_error(uint64_t token, const char *error) {
    NSLog(@"AirPlay error: %s", error);
    failed = true;
}

static void waitFor(double seconds) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (end.timeIntervalSinceNow > 0) {
        @autoreleasepool {
            [[NSRunLoop mainRunLoop] runMode:NSDefaultRunLoopMode beforeDate:end];
        }
    }
}

static bool advances(double duration) {
    double start = CMTimeGetSeconds(player.currentTime);
    if (!isfinite(start)) start = 0;
    size_t before = frames;
    NSLog(@"Testing %.2fs from %.3f, %zu frames, rate %g", duration, start, before, player.rate);
    // A stale range request on the discarded item used to cost around
    // nine seconds before the replacement's very first read.
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:duration + 5];
    while (!failed && deadline.timeIntervalSinceNow > 0) {
        waitFor(0.05);
        if (CMTimeGetSeconds(player.currentTime) >= start + duration && frames > before) return true;
    }
    NSLog(@"Stalled at %.3f, frames=%zu, error=%@, status=%ld, rate=%g, reason=%@", CMTimeGetSeconds(player.currentTime),
          atomic_load(&frames), player.currentItem.error, (long)player.currentItem.status, player.rate, player.reasonForWaitingToPlay);
    return false;
}

// Observe decoded audio before the muted output. Advancing through the
// silent parser pre-roll alone is insufficient to prove playback.
static _Atomic bool decoded;
static _Atomic int calls;
static _Atomic size_t tapped;
static _Atomic float lv, rv;
static void tap(MTAudioProcessingTapRef tap, CMItemCount count, MTAudioProcessingTapFlags flags,
                AudioBufferList *buffers, CMItemCount *got, MTAudioProcessingTapFlags *outFlags) {
    if (MTAudioProcessingTapGetSourceAudio(tap, count, buffers, outFlags, NULL, got) || !*got) return;
    float *left = buffers->mBuffers[0].mData;
    float *right = buffers->mNumberBuffers == 1 ? left + 1 : buffers->mBuffers[1].mData;
    calls++;
    tapped += *got;
    if (*left != 0 || *right != 0) { lv = *left; rv = *right; }
    if (fabsf(*left-0.125f)<0.001f && fabsf(*right+0.25f)<0.001f) decoded = true;
    for (unsigned i=0; i<buffers->mNumberBuffers; i++) memset(buffers->mBuffers[i].mData,0,buffers->mBuffers[i].mDataByteSize);
}

static BOOL observeMix(void) {
    AVAsset *asset = player.currentItem.asset;
    AVAssetTrack *track = [asset tracksWithMediaType:AVMediaTypeAudio].firstObject;
    if (!track) return NO;
    MTAudioProcessingTapCallbacks callbacks = {0};
    callbacks.version = kMTAudioProcessingTapCallbacksVersion_0;
    callbacks.process = tap;
    MTAudioProcessingTapRef processing = NULL;
    if (MTAudioProcessingTapCreate(NULL, &callbacks, kMTAudioProcessingTapCreationFlag_PreEffects, &processing)) return NO;
    AVMutableAudioMixInputParameters *params = [AVMutableAudioMixInputParameters audioMixInputParametersWithTrack:track];
    params.audioTapProcessor = processing;
    CFRelease(processing);
    AVMutableAudioMix *mix = [AVMutableAudioMix audioMix];
    mix.inputParameters = @[params];
    player.currentItem.audioMix = mix;
    return YES;
}

// Exercise AVKit's button states without opening a window or connecting
// to a receiver. Dismissal, highlighting, and a brief speaker handoff
// must not reconfigure the audio engine.
static BOOL testRoutes(void) {
    [NSApplication sharedApplication];
    picker = [[AMRoutePicker alloc] initWithFrame:NSMakeRect(0, 0, 32, 32)];
    [picker routePickerViewWillBeginPresentingRoutes:picker];
    [picker routePickerButtonColorForState:AVRoutePickerViewButtonStateNormalHighlighted];
    [picker routePickerViewDidEndPresentingRoutes:picker];
    waitFor(0.05);
    if (routeChanges) return NO;
    [picker routePickerViewWillBeginPresentingRoutes:picker];
    [picker routePickerButtonColorForState:AVRoutePickerViewButtonStateActive];
    waitFor(0.05);
    if (routeChanges != 1 || lastRoute != 1) return NO;
    [picker routePickerViewDidEndPresentingRoutes:picker];
    [picker routePickerButtonColorForState:AVRoutePickerViewButtonStateActiveHighlighted];
    [picker routePickerButtonColorForState:AVRoutePickerViewButtonStateNormal];
    [picker routePickerButtonColorForState:AVRoutePickerViewButtonStateActive];
    waitFor(0.6);
    if (routeChanges != 1 || !picker) return NO;
    [picker routePickerButtonColorForState:AVRoutePickerViewButtonStateNormal];
    waitFor(0.6);
    return routeChanges == 2 && lastRoute == 0 && !picker;
}

int main(void) {
    @autoreleasepool {
        if (!testRoutes()) { NSLog(@"Route state test failed"); return 10; }
        NSLog(@"Passed: cancel, selection, dismissal, speaker handoff, disconnect");
        prepare();
        player.volume = 0.0f;
        AVPlayer *selected = player;
        waitFor(0.3);
        if (frames != 0 || !observeMix()) return 1;
        am_airplay_start(1);
        if (!advances(1.5)) return 2;
        am_airplay_pause(1);
        waitFor(0.2);
        if (!decoded) { NSLog(@"No decoded stereo samples. Calls %d, %g %g. Request %zu", atomic_load(&calls),atomic_load(&lv),atomic_load(&rv),atomic_load(&frames)); return 8; }
        size_t before = frames;
        waitFor(0.4);
        if (frames != before) return 3;
        am_airplay_start(1);
        // Cross the end of the circular buffer and drain any startup lookahead.
        if (!advances(20.0) || frames * Frame < History) return 4;
        // An ordinary decoder or network pause should not stop the clock.
        // Test after the initial pre-roll has drained, in steady state.
        double start = CMTimeGetSeconds(player.currentTime);
        NSLog(@"Steady state lead %.3fs", (double)frames / Rate - start);
        size_t rendered = tapped;
        interrupted = true;
        waitFor(1.35);
        interrupted = false;
        double elapsed = CMTimeGetSeconds(player.currentTime) - start;
        NSLog(@"Clock advanced %.3fs during 1.35s decoder pause", elapsed);
        NSLog(@"Tap delivered %.3fs", (double)(tapped - rendered) / Rate);
        if (!isfinite(elapsed) || elapsed < 1.20 || tapped - rendered < Rate * 1.10) return 9;
        for (int i = 0; i < 3; i++) {
            AVPlayerItem *old = player.currentItem;
            am_airplay_discard(1, true);
            waitFor(0.15);
            if (player != selected || player.currentItem == old || !advances(1.25)) return 5;
        }
        am_airplay_discard(1, false);
        am_airplay_start(2);
        am_airplay_pause(1);
        am_airplay_discard(1, false);
        waitFor(0.15);
        if (player != selected || owner != 2 || !advances(0.6)) return 6;
        am_airplay_close();
        waitFor(0.15);
        if (failed || player || stream || owner) return 7;
        NSLog(@"Passed: decoded stereo mix, pause, resume, ring wrap, seek, replacement, stale callbacks, close");
        return 0;
    }
}
