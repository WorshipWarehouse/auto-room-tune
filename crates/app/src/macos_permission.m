#import <AVFoundation/AVFoundation.h>

int wing_microphone_authorization_status(void) {
    if (@available(macOS 10.14, *)) {
        return (int)[AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    }
    return -1;
}
