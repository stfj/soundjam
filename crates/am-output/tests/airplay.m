// Run on a Mac with clang -fobjc-arc -framework AppKit -framework AVKit
// -framework AVFoundation -framework CoreMedia -framework Foundation
// crates/am-output/tests/airplay.m -o /tmp/airplay-test && /tmp/airplay-test
// Uses a muted AVPlayer and generated silence. No account or receiver needed.
#import "../src/airplay.m"
#include <stdatomic.h>

static _Atomic size_t frames;
static _Atomic bool failed;

void am_airplay_render(uint64_t token, float *out, size_t count) {
    memset(out, 0, Frame * count);
    frames += count;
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
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:duration + 8];
    while (!failed && deadline.timeIntervalSinceNow > 0) {
        waitFor(0.05);
        if (CMTimeGetSeconds(player.currentTime) >= start + duration && frames > before) return true;
    }
    NSLog(@"Stalled at %.3f, frames=%zu, error=%@", CMTimeGetSeconds(player.currentTime),
          atomic_load(&frames), player.currentItem.error);
    return false;
}

int main(void) {
    @autoreleasepool {
        prepare();
        player.muted = YES;
        AVPlayer *selected = player;
        waitFor(0.3);
        if (frames != 0) return 1;
        am_airplay_start(1);
        if (!advances(1.0)) return 2;
        am_airplay_pause(1);
        waitFor(0.2);
        size_t before = frames;
        waitFor(0.4);
        if (frames != before) return 3;
        am_airplay_start(1);
        // Cross the end of the circular buffer.
        if (!advances(10.0) || frames * Frame < History) return 4;
        AVPlayerItem *old = player.currentItem;
        am_airplay_discard(1, true);
        waitFor(0.15);
        if (player != selected || player.currentItem == old || !advances(0.6)) return 5;
        am_airplay_discard(1, false);
        am_airplay_start(2);
        am_airplay_pause(1);
        am_airplay_discard(1, false);
        waitFor(0.15);
        if (player != selected || owner != 2 || !advances(0.6)) return 6;
        am_airplay_close();
        waitFor(0.15);
        if (failed || player || stream || owner) return 7;
        NSLog(@"Passed: silence, pause, resume, ring wrap, seek, replacement, stale callbacks, close");
        return 0;
    }
}
