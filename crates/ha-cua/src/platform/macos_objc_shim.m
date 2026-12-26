#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <Vision/Vision.h>
#include <errno.h>
#include <libproc.h>
#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static void ha_cua_write_cstr(char *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) {
        return;
    }
    if (!msg) {
        buf[0] = '\0';
        return;
    }
    size_t len = strlen(msg);
    if (len >= cap) {
        len = cap - 1;
    }
    memcpy(buf, msg, len);
    buf[len] = '\0';
}

static void ha_cua_write_nsstring(char *buf, size_t cap, NSString *str) {
    const char *utf8 = str ? [str UTF8String] : "";
    ha_cua_write_cstr(buf, cap, utf8 ? utf8 : "");
}

void ha_cua_free_buf(void *ptr) {
    if (ptr) {
        free(ptr);
    }
}

int32_t ha_cua_proc_identity(
    int32_t pid,
    uint64_t *out_sec,
    uint64_t *out_usec,
    char *path_buf,
    size_t path_cap,
    int32_t *out_errno
) {
    if (!out_sec || !out_usec || !out_errno) {
        return -1;
    }
    struct proc_bsdinfo info;
    memset(&info, 0, sizeof(info));
    errno = 0;
    int copied = proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, (int)sizeof(info));
    if (copied != (int)sizeof(info)) {
        *out_errno = (copied == 0) ? errno : 0;
        return -1;
    }
    *out_sec = info.pbi_start_tvsec;
    *out_usec = info.pbi_start_tvusec;
    *out_errno = 0;

    if (path_buf && path_cap > 0) {
        char tmp[4 * MAXPATHLEN];
        memset(tmp, 0, sizeof(tmp));
        errno = 0;
        int path_len = proc_pidpath(pid, tmp, (uint32_t)sizeof(tmp));
        if (path_len > 0) {
            ha_cua_write_cstr(path_buf, path_cap, tmp);
        } else {
            path_buf[0] = '\0';
        }
    }
    return 0;
}

int32_t ha_cua_frontmost_pid(void) {
    @autoreleasepool {
        NSRunningApplication *front = [[NSWorkspace sharedWorkspace] frontmostApplication];
        if (!front) {
            return -1;
        }
        return front.processIdentifier;
    }
}

int32_t ha_cua_list_running_apps(char **out_json, size_t *out_len) {
    if (!out_json || !out_len) {
        return -1;
    }
    *out_json = NULL;
    *out_len = 0;
    @autoreleasepool {
        NSWorkspace *ws = [NSWorkspace sharedWorkspace];
        NSRunningApplication *front = [ws frontmostApplication];
        pid_t front_pid = front ? front.processIdentifier : -1;
        NSArray<NSRunningApplication *> *apps = [ws runningApplications];
        NSMutableArray<NSDictionary *> *items = [NSMutableArray arrayWithCapacity:apps.count];
        for (NSRunningApplication *app in apps) {
            if (app.terminated) {
                continue;
            }
            pid_t pid = app.processIdentifier;
            NSMutableDictionary *entry = [NSMutableDictionary dictionary];
            entry[@"pid"] = @(pid);
            if (app.localizedName) {
                entry[@"name"] = app.localizedName;
            } else {
                entry[@"name"] = [NSNull null];
            }
            if (app.bundleIdentifier) {
                entry[@"bundleId"] = app.bundleIdentifier;
            } else {
                entry[@"bundleId"] = [NSNull null];
            }
            if (app.bundleURL && app.bundleURL.path) {
                entry[@"bundlePath"] = app.bundleURL.path;
            } else {
                entry[@"bundlePath"] = [NSNull null];
            }
            if (app.executableURL && app.executableURL.path) {
                entry[@"executablePath"] = app.executableURL.path;
            } else {
                entry[@"executablePath"] = [NSNull null];
            }
            entry[@"regular"] = [NSNumber numberWithBool:(app.activationPolicy == NSApplicationActivationPolicyRegular)];
            entry[@"frontmost"] = [NSNumber numberWithBool:(pid == front_pid)];
            [items addObject:entry];
        }
        NSError *json_err = nil;
        NSData *data = [NSJSONSerialization dataWithJSONObject:items options:0 error:&json_err];
        if (!data) {
            return -2;
        }
        size_t len = data.length;
        char *buf = (char *)malloc(len + 1);
        if (!buf) {
            return -3;
        }
        if (len > 0) {
            memcpy(buf, data.bytes, len);
        }
        buf[len] = '\0';
        *out_json = buf;
        *out_len = len;
        return 0;
    }
}

int32_t ha_cua_activate_app(int32_t pid, char *err_buf, size_t err_cap) {
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (!app || app.terminated) {
            ha_cua_write_cstr(err_buf, err_cap, "Application exited before activation");
            return 1;
        }
        [app unhide];
        BOOL ok = [app activateWithOptions:0];
        if (!ok) {
            ha_cua_write_cstr(err_buf, err_cap, "macOS refused application activation");
            return 2;
        }
        return 0;
    }
}

int32_t ha_cua_unhide_app(int32_t pid, char *err_buf, size_t err_cap) {
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (!app || app.terminated) {
            ha_cua_write_cstr(err_buf, err_cap, "Application exited before unhide");
            return 1;
        }
        [app unhide];
        return 0;
    }
}

int32_t ha_cua_launch_app(
    const char *app_path,
    int32_t activate,
    int32_t timeout_ms,
    int32_t *out_pid,
    char *err_buf,
    size_t err_cap
) {
    if (!app_path || !out_pid) {
        ha_cua_write_cstr(err_buf, err_cap, "Invalid launch arguments");
        return 1;
    }
    *out_pid = -1;
    @autoreleasepool {
        NSString *path = [NSString stringWithUTF8String:app_path];
        if (!path || path.length == 0) {
            ha_cua_write_cstr(err_buf, err_cap, "Application path is not valid UTF-8");
            return 1;
        }
        NSURL *url = [NSURL fileURLWithPath:path];
        NSWorkspaceOpenConfiguration *cfg = [NSWorkspaceOpenConfiguration configuration];
        cfg.activates = (activate != 0);
        cfg.createsNewApplicationInstance = NO;

        __block int32_t result_pid = -1;
        __block NSString *result_err = nil;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);

        [[NSWorkspace sharedWorkspace] openApplicationAtURL:url
                                              configuration:cfg
                                          completionHandler:^(NSRunningApplication *app, NSError *error) {
            if (app) {
                result_pid = app.processIdentifier;
            } else {
                result_err = error ? error.localizedDescription : @"Application launch failed";
            }
            dispatch_semaphore_signal(sem);
        }];

        int64_t wait_ns = (timeout_ms > 0 ? (int64_t)timeout_ms : 15000) * 1000000LL;
        long timed_out = dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, wait_ns));
        if (timed_out != 0) {
            ha_cua_write_cstr(err_buf, err_cap, "Application launch timed out");
            return 2;
        }
        if (result_pid <= 0) {
            ha_cua_write_nsstring(err_buf, err_cap, result_err ? result_err : @"Application launch failed");
            return 3;
        }
        *out_pid = result_pid;
        return 0;
    }
}

static CGImageRef ha_cua_resize_image(CGImageRef src, size_t dst_w, size_t dst_h) {
    if (!src || dst_w == 0 || dst_h == 0) {
        return NULL;
    }
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    if (!cs) {
        return NULL;
    }
    CGContextRef ctx = CGBitmapContextCreate(
        NULL,
        dst_w,
        dst_h,
        8,
        0,
        cs,
        (CGBitmapInfo)kCGImageAlphaPremultipliedLast
    );
    CGColorSpaceRelease(cs);
    if (!ctx) {
        return NULL;
    }
    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawImage(ctx, CGRectMake(0, 0, (CGFloat)dst_w, (CGFloat)dst_h), src);
    CGImageRef scaled = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    return scaled;
}

static NSData *ha_cua_encode_png(CGImageRef image) {
    if (!image) {
        return nil;
    }
    NSMutableData *data = [NSMutableData data];
    CFStringRef uti = (__bridge CFStringRef)UTTypePNG.identifier;
    CGImageDestinationRef dest = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)data, uti, 1, NULL);
    if (!dest) {
        return nil;
    }
    CGImageDestinationAddImage(dest, image, NULL);
    bool finalized = CGImageDestinationFinalize(dest);
    CFRelease(dest);
    if (!finalized) {
        return nil;
    }
    return data;
}

static int ha_cua_double_eq(double a, double b) {
    return fabs(a - b) < 0.5;
}

int32_t ha_cua_capture_window_png(
    uint32_t window_id,
    int32_t pid,
    double exp_x,
    double exp_y,
    double exp_w,
    double exp_h,
    uint32_t long_edge,
    uint32_t max_bytes,
    uint32_t timeout_ms,
    uint8_t **out_png,
    size_t *out_len,
    uint32_t *out_w,
    uint32_t *out_h,
    char *err_code,
    size_t code_cap,
    char *err_msg,
    size_t msg_cap
) {
    if (!out_png || !out_len || !out_w || !out_h) {
        ha_cua_write_cstr(err_code, code_cap, "INVALID_ARGUMENT");
        ha_cua_write_cstr(err_msg, msg_cap, "Invalid capture output pointers");
        return -1;
    }
    *out_png = NULL;
    *out_len = 0;
    *out_w = 0;
    *out_h = 0;

    @autoreleasepool {
        if (!CGPreflightScreenCaptureAccess()) {
            ha_cua_write_cstr(err_code, code_cap, "PERMISSION_DENIED");
            ha_cua_write_cstr(err_msg, msg_cap, "Screen Recording permission is not granted");
            return -1;
        }

        int64_t wait_ns = (timeout_ms > 0 ? (int64_t)timeout_ms : 10000) * 1000000LL;
        dispatch_semaphore_t sc_sem = dispatch_semaphore_create(0);
        __block SCShareableContent *content = nil;
        __block NSError *sc_err = nil;
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                  onScreenWindowsOnly:NO
                                                    completionHandler:^(SCShareableContent *c, NSError *err) {
            content = c;
            sc_err = err;
            dispatch_semaphore_signal(sc_sem);
        }];
        if (dispatch_semaphore_wait(sc_sem, dispatch_time(DISPATCH_TIME_NOW, wait_ns)) != 0) {
            ha_cua_write_cstr(err_code, code_cap, "CAPTURE_TIMEOUT");
            ha_cua_write_cstr(err_msg, msg_cap, "Timed out querying shareable windows");
            return -1;
        }
        if (!content) {
            ha_cua_write_cstr(err_code, code_cap, CGPreflightScreenCaptureAccess() ? "INTERNAL_ERROR" : "PERMISSION_DENIED");
            ha_cua_write_nsstring(err_msg, msg_cap, sc_err ? sc_err.localizedDescription : @"Failed to query shareable content");
            return -1;
        }

        SCWindow *matched = nil;
        for (SCWindow *w in content.windows) {
            if (w.windowID == window_id && w.owningApplication && w.owningApplication.processID == pid) {
                matched = w;
                break;
            }
        }
        if (!matched) {
            ha_cua_write_cstr(err_code, code_cap, "WINDOW_UNAVAILABLE");
            ha_cua_write_cstr(err_msg, msg_cap, "Selected window is not available for capture");
            return -1;
        }

        CGRect frame = matched.frame;
        if (!ha_cua_double_eq(frame.origin.x, exp_x) ||
            !ha_cua_double_eq(frame.origin.y, exp_y) ||
            !ha_cua_double_eq(frame.size.width, exp_w) ||
            !ha_cua_double_eq(frame.size.height, exp_h)) {
            ha_cua_write_cstr(err_code, code_cap, "WINDOW_CHANGED");
            ha_cua_write_cstr(err_msg, msg_cap, "Window frame changed before capture");
            return -1;
        }

        SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:matched];
        SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
        double scale = (double)filter.pointPixelScale;
        if (scale <= 0.0 || !isfinite(scale)) {
            scale = 1.0;
        }
        size_t px_w = (size_t)ceil(filter.contentRect.size.width * scale);
        size_t px_h = (size_t)ceil(filter.contentRect.size.height * scale);
        if (px_w == 0 || px_h == 0) {
            ha_cua_write_cstr(err_code, code_cap, "INTERNAL_ERROR");
            ha_cua_write_cstr(err_msg, msg_cap, "Capture reported invalid pixel dimensions");
            return -1;
        }
        cfg.width = px_w;
        cfg.height = px_h;
        cfg.showsCursor = NO;
        cfg.ignoreShadowsSingleWindow = YES;
        cfg.ignoreGlobalClipSingleWindow = YES;
        if (@available(macOS 14.2, *)) {
            cfg.includeChildWindows = NO;
        }

        dispatch_semaphore_t cap_sem = dispatch_semaphore_create(0);
        __block CGImageRef raw_image = NULL;
        __block NSError *cap_err = nil;
        [SCScreenshotManager captureImageWithFilter:filter
                                      configuration:cfg
                                  completionHandler:^(CGImageRef image, NSError *err) {
            if (image) {
                raw_image = CGImageRetain(image);
            }
            cap_err = err;
            dispatch_semaphore_signal(cap_sem);
        }];
        if (dispatch_semaphore_wait(cap_sem, dispatch_time(DISPATCH_TIME_NOW, wait_ns)) != 0) {
            if (raw_image) {
                CGImageRelease(raw_image);
            }
            ha_cua_write_cstr(err_code, code_cap, "CAPTURE_TIMEOUT");
            ha_cua_write_cstr(err_msg, msg_cap, "Timed out capturing window screenshot");
            return -1;
        }
        if (!raw_image) {
            ha_cua_write_cstr(err_code, code_cap, CGPreflightScreenCaptureAccess() ? "INTERNAL_ERROR" : "PERMISSION_DENIED");
            ha_cua_write_nsstring(err_msg, msg_cap, cap_err ? cap_err.localizedDescription : @"Window capture failed without an image");
            return -1;
        }

        CGImageRef current_img = raw_image;
        size_t cur_w = CGImageGetWidth(current_img);
        size_t cur_h = CGImageGetHeight(current_img);

        if (long_edge > 0) {
            size_t max_side = (cur_w > cur_h) ? cur_w : cur_h;
            if (max_side > long_edge) {
                double ratio = (double)long_edge / (double)max_side;
                size_t tw = (size_t)llround((double)cur_w * ratio);
                size_t th = (size_t)llround((double)cur_h * ratio);
                if (tw < 1) tw = 1;
                if (th < 1) th = 1;
                CGImageRef scaled = ha_cua_resize_image(current_img, tw, th);
                if (!scaled) {
                    CGImageRelease(current_img);
                    ha_cua_write_cstr(err_code, code_cap, "INTERNAL_ERROR");
                    ha_cua_write_cstr(err_msg, msg_cap, "Failed to resize screenshot image");
                    return -1;
                }
                CGImageRelease(current_img);
                current_img = scaled;
                cur_w = tw;
                cur_h = th;
            }
        }

        NSData *png = ha_cua_encode_png(current_img);
        int steps = 0;
        while (png && max_bytes > 0 && png.length > max_bytes && steps < 4) {
            size_t max_side = (cur_w > cur_h) ? cur_w : cur_h;
            if (max_side <= 320) {
                break;
            }
            size_t tw = (size_t)llround((double)cur_w * 0.75);
            size_t th = (size_t)llround((double)cur_h * 0.75);
            if (tw < 1) tw = 1;
            if (th < 1) th = 1;
            CGImageRef scaled = ha_cua_resize_image(current_img, tw, th);
            if (!scaled) {
                break;
            }
            CGImageRelease(current_img);
            current_img = scaled;
            cur_w = tw;
            cur_h = th;
            png = ha_cua_encode_png(current_img);
            steps += 1;
        }
        CGImageRelease(current_img);

        if (!png) {
            ha_cua_write_cstr(err_code, code_cap, "INTERNAL_ERROR");
            ha_cua_write_cstr(err_msg, msg_cap, "Failed to encode screenshot PNG");
            return -1;
        }
        if (max_bytes > 0 && png.length > max_bytes) {
            ha_cua_write_cstr(err_code, code_cap, "CAPTURE_TOO_LARGE");
            ha_cua_write_cstr(err_msg, msg_cap, "Encoded PNG exceeds configured maxBytes limit");
            return -1;
        }

        size_t n = png.length;
        uint8_t *buf = (uint8_t *)malloc(n);
        if (!buf) {
            ha_cua_write_cstr(err_code, code_cap, "INTERNAL_ERROR");
            ha_cua_write_cstr(err_msg, msg_cap, "Out of memory allocating PNG buffer");
            return -1;
        }
        memcpy(buf, png.bytes, n);
        *out_png = buf;
        *out_len = n;
        *out_w = (uint32_t)cur_w;
        *out_h = (uint32_t)cur_h;
        return 0;
    }
}

int32_t ha_cua_pasteboard_read_text(
    uint32_t max_bytes,
    char **out_text,
    size_t *out_len,
    int64_t *out_change_count,
    int32_t *out_has_text,
    char *err_buf,
    size_t err_cap
) {
    if (!out_text || !out_len || !out_change_count || !out_has_text) {
        ha_cua_write_cstr(err_buf, err_cap, "Invalid pasteboard output pointers");
        return -1;
    }
    *out_text = NULL;
    *out_len = 0;
    *out_has_text = 0;
    @autoreleasepool {
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        *out_change_count = (int64_t)pb.changeCount;
        NSString *str = [pb stringForType:NSPasteboardTypeString];
        if (!str) {
            return 0;
        }
        NSData *utf8 = [str dataUsingEncoding:NSUTF8StringEncoding];
        if (!utf8) {
            ha_cua_write_cstr(err_buf, err_cap, "Failed to encode clipboard text as UTF-8");
            return -1;
        }
        if (max_bytes > 0 && utf8.length > max_bytes) {
            ha_cua_write_cstr(err_buf, err_cap, "Clipboard text exceeds maxClipboardBytes limit");
            return -2;
        }
        size_t len = utf8.length;
        char *buf = (char *)malloc(len + 1);
        if (!buf) {
            ha_cua_write_cstr(err_buf, err_cap, "Out of memory reading clipboard");
            return -1;
        }
        if (len > 0) {
            memcpy(buf, utf8.bytes, len);
        }
        buf[len] = '\0';
        *out_text = buf;
        *out_len = len;
        *out_has_text = 1;
        return 0;
    }
}

int32_t ha_cua_pasteboard_write_text(
    const char *utf8,
    size_t len,
    int64_t *out_change_count,
    char *err_buf,
    size_t err_cap
) {
    if (!utf8 || !out_change_count) {
        ha_cua_write_cstr(err_buf, err_cap, "Invalid pasteboard write arguments");
        return -1;
    }
    @autoreleasepool {
        NSString *str = [[NSString alloc] initWithBytes:utf8 length:len encoding:NSUTF8StringEncoding];
        if (!str) {
            ha_cua_write_cstr(err_buf, err_cap, "Paste text is not valid UTF-8");
            return -1;
        }
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];
        BOOL ok = [pb setString:str forType:NSPasteboardTypeString];
        if (!ok) {
            ha_cua_write_cstr(err_buf, err_cap, "Failed to write text to macOS pasteboard");
            return -1;
        }
        *out_change_count = (int64_t)pb.changeCount;
        return 0;
    }
}

void ha_cua_pasteboard_clear(void) {
    @autoreleasepool {
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];
    }
}

int32_t ha_cua_ocr_png(
    const uint8_t *png_bytes,
    size_t png_len,
    double win_x,
    double win_y,
    double win_w,
    double win_h,
    char **out_json,
    size_t *out_len,
    char *err_buf,
    size_t err_cap
) {
    if (!png_bytes || png_len == 0 || !out_json || !out_len) {
        ha_cua_write_cstr(err_buf, err_cap, "Invalid OCR arguments");
        return -1;
    }
    if (!isfinite(win_x) || !isfinite(win_y) || !isfinite(win_w) || !isfinite(win_h) ||
        win_w <= 0.0 || win_h <= 0.0) {
        ha_cua_write_cstr(err_buf, err_cap, "Invalid window bounds for OCR");
        return -1;
    }
    *out_json = NULL;
    *out_len = 0;

    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:png_bytes length:png_len];
        if (!data) {
            ha_cua_write_cstr(err_buf, err_cap, "Failed to allocate NSData for OCR input");
            return -2;
        }

        CGImageSourceRef img_src = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
        if (!img_src || CGImageSourceGetCount(img_src) == 0) {
            if (img_src) {
                CFRelease(img_src);
            }
            ha_cua_write_cstr(err_buf, err_cap, "Input bytes are not a valid image");
            return -1;
        }
        uint32_t img_w = 0;
        uint32_t img_h = 0;
        CFDictionaryRef props = CGImageSourceCopyPropertiesAtIndex(img_src, 0, NULL);
        if (props) {
            NSDictionary *dict = (__bridge NSDictionary *)props;
            NSNumber *w_num = dict[(__bridge NSString *)kCGImagePropertyPixelWidth];
            NSNumber *h_num = dict[(__bridge NSString *)kCGImagePropertyPixelHeight];
            if (w_num && h_num && w_num.doubleValue > 0.0 && h_num.doubleValue > 0.0) {
                img_w = (uint32_t)w_num.unsignedIntValue;
                img_h = (uint32_t)h_num.unsignedIntValue;
            }
            CFRelease(props);
        }
        CFRelease(img_src);
        if (img_w == 0 || img_h == 0) {
            ha_cua_write_cstr(err_buf, err_cap, "Failed to read image pixel dimensions");
            return -1;
        }

        VNRecognizeTextRequest *req = [[VNRecognizeTextRequest alloc] init];
        req.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
        req.recognitionLanguages = @[@"zh-Hans", @"en-US"];
        req.usesLanguageCorrection = YES;

        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithData:data options:@{}];
        NSError *vn_err = nil;
        BOOL ok = [handler performRequests:@[req] error:&vn_err];
        if (!ok) {
            ha_cua_write_nsstring(err_buf, err_cap, vn_err ? vn_err.localizedDescription : @"Vision OCR request failed");
            return -2;
        }

        NSMutableArray<NSDictionary *> *boxes = [NSMutableArray array];
        for (VNRecognizedTextObservation *obs in req.results) {
            NSArray<VNRecognizedText *> *cands = [obs topCandidates:1];
            if (cands.count == 0) {
                continue;
            }
            VNRecognizedText *top = cands[0];
            NSString *text = top.string;
            if (!text || text.length == 0) {
                continue;
            }
            CGRect bb = obs.boundingBox;
            double bx = win_x + (double)bb.origin.x * win_w;
            double by = win_y + (1.0 - (double)bb.origin.y - (double)bb.size.height) * win_h;
            double bw = (double)bb.size.width * win_w;
            double bh = (double)bb.size.height * win_h;
            if (!isfinite(bx) || !isfinite(by) || !isfinite(bw) || !isfinite(bh) ||
                bw <= 0.0 || bh <= 0.0) {
                continue;
            }
            [boxes addObject:@{
                @"text": text,
                @"bounds": @{
                    @"x": @(bx),
                    @"y": @(by),
                    @"width": @(bw),
                    @"height": @(bh),
                },
                @"confidence": @((double)top.confidence),
            }];
        }

        NSDictionary *payload = @{
            @"boxes": boxes,
            @"imageWidth": @(img_w),
            @"imageHeight": @(img_h),
        };
        NSError *json_err = nil;
        NSData *json_data = [NSJSONSerialization dataWithJSONObject:payload options:0 error:&json_err];
        if (!json_data) {
            ha_cua_write_nsstring(err_buf, err_cap, json_err ? json_err.localizedDescription : @"Failed to serialize OCR JSON");
            return -3;
        }
        size_t len = json_data.length;
        char *buf = (char *)malloc(len + 1);
        if (!buf) {
            ha_cua_write_cstr(err_buf, err_cap, "Out of memory allocating OCR JSON buffer");
            return -3;
        }
        if (len > 0) {
            memcpy(buf, json_data.bytes, len);
        }
        buf[len] = '\0';
        *out_json = buf;
        *out_len = len;
        return 0;
    }
}
