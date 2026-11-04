/* Synthetic media regression: decode through Windows Media Foundation.
 * Run only in a disposable guest prefix, never against player content. */
#define COBJMACROS
#include <windows.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <stdio.h>

int wmain(int argc, WCHAR **argv)
{
    IMFSourceReader *reader = NULL;
    IMFMediaType *type = NULL;
    IMFSample *sample = NULL;
    HRESULT hr;
    DWORD stream, flags;
    LONGLONG time;
    unsigned samples = 0;
    int audio;
    FILE *report = stdout;
    if (argc != 3 && argc != 4) return 2;
    if (argc == 4 && !(report = _wfopen(argv[3], L"w"))) return 2;
    setvbuf(report, NULL, _IONBF, 0);
    audio = !wcscmp(argv[2], L"audio");
    stream = audio ? MF_SOURCE_READER_FIRST_AUDIO_STREAM : MF_SOURCE_READER_FIRST_VIDEO_STREAM;
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    hr = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    if (FAILED(hr)) goto done;
    fprintf(report, "MEDIA_STAGE source-open\n");
    hr = MFCreateSourceReaderFromURL(argv[1], NULL, &reader);
    if (FAILED(hr)) goto done;
    fprintf(report, "MEDIA_STAGE stream-selection\n");
    hr = IMFSourceReader_SetStreamSelection(reader, MF_SOURCE_READER_ALL_STREAMS, FALSE);
    if (FAILED(hr)) goto done;
    hr = IMFSourceReader_SetStreamSelection(reader, stream, TRUE);
    if (FAILED(hr)) goto done;
    hr = MFCreateMediaType(&type);
    if (FAILED(hr)) goto done;
    IMFMediaType_SetGUID(type, &MF_MT_MAJOR_TYPE, audio ? &MFMediaType_Audio : &MFMediaType_Video);
    IMFMediaType_SetGUID(type, &MF_MT_SUBTYPE, audio ? &MFAudioFormat_PCM : &MFVideoFormat_NV12);
    if (audio)
    {
        IMFMediaType_SetUINT32(type, &MF_MT_AUDIO_NUM_CHANNELS, 1);
        IMFMediaType_SetUINT32(type, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 44100);
        IMFMediaType_SetUINT32(type, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        IMFMediaType_SetUINT32(type, &MF_MT_AUDIO_BLOCK_ALIGNMENT, 2);
        IMFMediaType_SetUINT32(type, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 88200);
    }
    fprintf(report, "MEDIA_STAGE output-type\n");
    hr = IMFSourceReader_SetCurrentMediaType(reader, stream, NULL, type);
    if (FAILED(hr)) goto done;
    if (!audio)
    {
        IMFMediaType *current = NULL;
        UINT64 dimensions = 0;
        hr = IMFSourceReader_GetCurrentMediaType(reader, stream, &current);
        if (FAILED(hr)) goto done;
        hr = IMFMediaType_GetUINT64(current, &MF_MT_FRAME_SIZE, &dimensions);
        IMFMediaType_Release(current);
        fprintf(report, "MEDIA_SIZE width=%u height=%u\n", (unsigned)(dimensions >> 32), (unsigned)dimensions);
        /* All synthetic controls are 128x96. Reject a substituted movie. */
        if (FAILED(hr) || dimensions != (((UINT64)128 << 32) | 96)) { hr = E_FAIL; goto done; }
    }
    fprintf(report, "MEDIA_STAGE read-samples\n");
    for (unsigned i = 0; i < 1000; ++i)
    {
        hr = IMFSourceReader_ReadSample(reader, stream, 0, NULL, &flags, &time, &sample);
        if (FAILED(hr)) break;
        if (sample) { ++samples; IMFSample_Release(sample); sample = NULL; }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM) break;
        if (flags & MF_SOURCE_READERF_ERROR) { hr = E_FAIL; break; }
    }
done:
    fprintf(report, "MEDIA_RESULT kind=%s hr=%08lx samples=%u\n", audio ? "audio" : "video", (unsigned long)hr, samples);
    if (report != stdout) fclose(report);
    if (type) IMFMediaType_Release(type);
    if (reader) IMFSourceReader_Release(reader);
    MFShutdown();
    CoUninitialize();
    return FAILED(hr) || !samples;
}
