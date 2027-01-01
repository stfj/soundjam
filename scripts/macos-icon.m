// The Dock supplies a gray plate for transparent legacy icons. Give the
// macOS bundle its own opaque background, keeping the sidebar mark transparent.
#import <AppKit/AppKit.h>

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 3) return 1;
        NSImage *mark = [[NSImage alloc] initWithContentsOfFile:
            [NSString stringWithUTF8String:argv[1]]];
        if (!mark.isValid) return 1;
        NSBitmapImageRep *plate = [[NSBitmapImageRep alloc]
            initWithBitmapDataPlanes:NULL pixelsWide:1024 pixelsHigh:1024
            bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO
            colorSpaceName:NSCalibratedRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
        NSGraphicsContext *context = [NSGraphicsContext graphicsContextWithBitmapImageRep:plate];
        if (!context) return 1;
        [NSGraphicsContext saveGraphicsState];
        NSGraphicsContext.currentContext = context;
        NSRect bounds = NSMakeRect(0, 0, 1024, 1024);
        [[NSColor colorWithSRGBRed:0.74 green:0.94 blue:0.88 alpha:1] setFill];
        NSRectFill(bounds);
        [mark drawInRect:bounds fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1];
        [NSGraphicsContext restoreGraphicsState];
        NSData *png = [plate representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        return [png writeToFile:[NSString stringWithUTF8String:argv[2]] atomically:YES] ? 0 : 1;
    }
}
