// Apple requires an audio render block and asynchronous authorization callbacks.
// Only the main queue owns the session. The render block holds its audio request,
// never a Rust address or a user-controlled buffer.
#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <Speech/Speech.h>

typedef void (*TCSpeechEvent)(uint64_t token, int event, const uint8_t *bytes, size_t length);
enum { TCReady = 1, TCText, TCUnsupported, TCPermission, TCMicrophone, TCFailed, TCUnbundled };

API_AVAILABLE(macos(10.15))
@interface TCVoiceInput : NSObject
@property uint64_t token;
@property TCSpeechEvent deliver;
@property(nonatomic, strong) SFSpeechRecognizer *recognizer;
@property(nonatomic, strong) SFSpeechAudioBufferRecognitionRequest *request;
@property(nonatomic, strong) SFSpeechRecognitionTask *task;
@property(nonatomic, strong) AVAudioEngine *engine;
@property BOOL tapped;
- (void)authorize;
- (void)close:(BOOL)finish;
@end

static TCVoiceInput *active API_AVAILABLE(macos(10.15));

@implementation TCVoiceInput

- (void)stopAudio {
    if (self.tapped) {
        self.tapped = NO;
        [self.engine.inputNode removeTapOnBus:0];
    }
    [self.engine stop];
    self.engine = nil;
    [self.request endAudio];
    self.request = nil;
}

- (void)close:(BOOL)finish {
    if (active != self) return;
    if (finish && self.task) {
        [self stopAudio];
        [self.task finish];
    } else {
        // Queued permission replies and recognition results must now do nothing.
        [self stopAudio];
        [self.task cancel];
        self.task = nil;
        active = nil;
    }
}

- (void)complete:(int)event text:(NSString *)text {
    if (active != self) return;
    uint64_t token = self.token;
    TCSpeechEvent callback = self.deliver;
    [self close:NO];
    NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
    callback(token, event, data.bytes, data.length);
}

- (void)listen {
    if (active != self) return;
    if (!NSApp.active || !self.recognizer.isAvailable || !self.recognizer.supportsOnDeviceRecognition) {
        [self complete:TCUnsupported text:nil];
        return;
    }

    // Audio devices can disappear at any point during setup. In particular,
    // installing a tap on a disconnected route can raise an AVAudioEngine exception.
    @try {
        self.engine = [AVAudioEngine new];
        AVAudioInputNode *input = self.engine.inputNode;
        AVAudioFormat *format = [input outputFormatForBus:0];
        if (format.channelCount == 0 || format.sampleRate <= 0) {
            [self complete:TCMicrophone text:nil];
            return;
        }
        SFSpeechAudioBufferRecognitionRequest *request = [SFSpeechAudioBufferRecognitionRequest new];
        request.requiresOnDeviceRecognition = YES;
        request.shouldReportPartialResults = NO;
        request.taskHint = SFSpeechRecognitionTaskHintDictation;
        self.request = request;

        __weak TCVoiceInput *weakSelf = self;
        self.task = [self.recognizer recognitionTaskWithRequest:request
            resultHandler:^(SFSpeechRecognitionResult *result, NSError *error) {
                dispatch_async(dispatch_get_main_queue(), ^{
                    TCVoiceInput *owner = weakSelf;
                    if (result.isFinal) {
                        [owner complete:TCText text:result.bestTranscription.formattedString];
                    } else if (error) {
                        [owner complete:TCFailed text:nil];
                    }
                });
            }];
        if (!self.task) {
            [self complete:TCFailed text:nil];
            return;
        }
        [input installTapOnBus:0 bufferSize:1024 format:format
            block:^(AVAudioPCMBuffer *buffer, AVAudioTime *when) {
                [request appendAudioPCMBuffer:buffer];
            }];
        self.tapped = YES;
        [self.engine prepare];
        NSError *error = nil;
        if (![self.engine startAndReturnError:&error]) {
            [self complete:TCMicrophone text:nil];
            return;
        }
        self.deliver(self.token, TCReady, NULL, 0);
    } @catch (NSException *exception) {
        [self complete:TCMicrophone text:nil];
    }
}

- (void)authorize {
    NSBundle *bundle = NSBundle.mainBundle;
    if (![bundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"] ||
        ![bundle objectForInfoDictionaryKey:@"NSSpeechRecognitionUsageDescription"]) {
        [self complete:TCUnbundled text:nil];
        return;
    }
    self.recognizer = [[SFSpeechRecognizer alloc] initWithLocale:NSLocale.currentLocale];
    if (!self.recognizer.supportsOnDeviceRecognition) {
        [self complete:TCUnsupported text:nil];
        return;
    }
    __weak TCVoiceInput *weakSelf = self;
    [SFSpeechRecognizer requestAuthorization:^(SFSpeechRecognizerAuthorizationStatus status) {
        dispatch_async(dispatch_get_main_queue(), ^{
            TCVoiceInput *owner = weakSelf;
            if (!owner || owner != active) return;
            if (status != SFSpeechRecognizerAuthorizationStatusAuthorized) {
                [owner complete:TCPermission text:nil];
                return;
            }
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed) {
                dispatch_async(dispatch_get_main_queue(), ^{
                    TCVoiceInput *session = weakSelf;
                    if (allowed) [session listen];
                    else [session complete:TCPermission text:nil];
                });
            }];
        });
    }];
}
@end

void tc_voice_begin(uint64_t token, TCSpeechEvent callback) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (@available(macOS 10.15, *)) {
            [active close:NO];
            TCVoiceInput *session = [TCVoiceInput new];
            active = session;
            session.token = token;
            session.deliver = callback;
            [session authorize];
        } else {
            callback(token, TCUnsupported, NULL, 0);
        }
    });
}

void tc_voice_end(uint64_t token, bool finish) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (@available(macOS 10.15, *)) {
            TCVoiceInput *session = active;
            if (session.token == token) [session close:finish];
        }
    });
}
