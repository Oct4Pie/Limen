#include <AudioToolbox/AudioToolbox.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum {
    LIMEN_AUDIO_BUFFER_COUNT = 8,
    LIMEN_AUDIO_BUFFER_BYTES = 16 * 1024,
};

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef buffers[LIMEN_AUDIO_BUFFER_COUNT];
    int in_use[LIMEN_AUDIO_BUFFER_COUNT];
    pthread_mutex_t lock;
    pthread_cond_t available;
    int started;
    int stopping;
    uint64_t completed_bytes;
} LimenAudioOutput;

static void output_callback(void *opaque, AudioQueueRef queue, AudioQueueBufferRef buffer) {
    (void)queue;
    LimenAudioOutput *output = (LimenAudioOutput *)opaque;
    if (output == NULL) {
        return;
    }
    pthread_mutex_lock(&output->lock);
    for (size_t index = 0; index < LIMEN_AUDIO_BUFFER_COUNT; ++index) {
        if (output->buffers[index] == buffer) {
            output->completed_bytes += buffer->mAudioDataByteSize;
            output->in_use[index] = 0;
            break;
        }
    }
    pthread_cond_signal(&output->available);
    pthread_mutex_unlock(&output->lock);
}

uint64_t limen_audio_output_completed_bytes(void *opaque) {
    LimenAudioOutput *output = (LimenAudioOutput *)opaque;
    if (output == NULL) {
        return 0;
    }
    pthread_mutex_lock(&output->lock);
    uint64_t bytes = output->completed_bytes;
    pthread_mutex_unlock(&output->lock);
    return bytes;
}

void *limen_audio_output_new(uint32_t sample_rate, uint32_t channels, uint32_t bits_per_sample) {
    if (sample_rate == 0 || channels == 0 || bits_per_sample != 16) {
        return NULL;
    }
    LimenAudioOutput *output = calloc(1, sizeof(*output));
    if (output == NULL) {
        return NULL;
    }
    if (pthread_mutex_init(&output->lock, NULL) != 0 ||
        pthread_cond_init(&output->available, NULL) != 0) {
        free(output);
        return NULL;
    }

    AudioStreamBasicDescription format = {0};
    format.mSampleRate = (Float64)sample_rate;
    format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = kLinearPCMFormatFlagIsSignedInteger | kLinearPCMFormatFlagIsPacked;
    format.mFramesPerPacket = 1;
    format.mChannelsPerFrame = channels;
    format.mBitsPerChannel = bits_per_sample;
    format.mBytesPerFrame = channels * (bits_per_sample / 8);
    format.mBytesPerPacket = format.mBytesPerFrame;

    OSStatus status = AudioQueueNewOutput(
        &format, output_callback, output, NULL, NULL, 0, &output->queue);
    if (status != noErr) {
        pthread_cond_destroy(&output->available);
        pthread_mutex_destroy(&output->lock);
        free(output);
        return NULL;
    }
    for (size_t index = 0; index < LIMEN_AUDIO_BUFFER_COUNT; ++index) {
        status = AudioQueueAllocateBuffer(
            output->queue, LIMEN_AUDIO_BUFFER_BYTES, &output->buffers[index]);
        if (status != noErr) {
            AudioQueueDispose(output->queue, true);
            pthread_cond_destroy(&output->available);
            pthread_mutex_destroy(&output->lock);
            free(output);
            return NULL;
        }
    }
    return output;
}

static int acquire_buffer(LimenAudioOutput *output) {
    pthread_mutex_lock(&output->lock);
    for (;;) {
        if (output->stopping) {
            pthread_mutex_unlock(&output->lock);
            return -1;
        }
        for (size_t index = 0; index < LIMEN_AUDIO_BUFFER_COUNT; ++index) {
            if (!output->in_use[index]) {
                output->in_use[index] = 1;
                pthread_mutex_unlock(&output->lock);
                return (int)index;
            }
        }
        pthread_cond_wait(&output->available, &output->lock);
    }
}

int limen_audio_output_write(void *opaque, const uint8_t *bytes, size_t length) {
    LimenAudioOutput *output = (LimenAudioOutput *)opaque;
    if (output == NULL || bytes == NULL || length == 0) {
        return -1;
    }
    size_t offset = 0;
    while (offset < length) {
        int index = acquire_buffer(output);
        if (index < 0) {
            return -1;
        }
        size_t count = length - offset;
        if (count > LIMEN_AUDIO_BUFFER_BYTES) {
            count = LIMEN_AUDIO_BUFFER_BYTES;
        }
        AudioQueueBufferRef buffer = output->buffers[index];
        memcpy(buffer->mAudioData, bytes + offset, count);
        buffer->mAudioDataByteSize = (UInt32)count;
        OSStatus status = AudioQueueEnqueueBuffer(output->queue, buffer, 0, NULL);
        if (status != noErr) {
            pthread_mutex_lock(&output->lock);
            output->in_use[index] = 0;
            pthread_cond_signal(&output->available);
            pthread_mutex_unlock(&output->lock);
            return (int)status;
        }
        if (!output->started) {
            status = AudioQueueStart(output->queue, NULL);
            if (status != noErr) {
                return (int)status;
            }
            output->started = 1;
        }
        offset += count;
    }
    return 0;
}

void limen_audio_output_free(void *opaque) {
    LimenAudioOutput *output = (LimenAudioOutput *)opaque;
    if (output == NULL) {
        return;
    }
    pthread_mutex_lock(&output->lock);
    output->stopping = 1;
    pthread_cond_broadcast(&output->available);
    pthread_mutex_unlock(&output->lock);
    if (output->queue != NULL) {
        AudioQueueStop(output->queue, true);
        AudioQueueDispose(output->queue, true);
    }
    pthread_cond_destroy(&output->available);
    pthread_mutex_destroy(&output->lock);
    free(output);
}
