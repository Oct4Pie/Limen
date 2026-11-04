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
    if (argc != 3) return 2;
    audio = !wcscmp(argv[2], L"audio");
    stream = audio ? MF_SOURCE_READER_FIRST_AUDIO_STREAM : MF_SOURCE_READER_FIRST_VIDEO_STREAM;
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    hr = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    if (FAILED(hr)) goto done;
    fprintf(stderr, "MEDIA_STAGE source-open\n");
    hr = MFCreateSourceReaderFromURL(argv[1], NULL, &reader);
    if (FAILED(hr)) goto done;
    fprintf(stderr, "MEDIA_STAGE stream-selection\n");
    hr = IMFSourceReader_SetStreamSelection(reader, MF_SOURCE_READER_ALL_STREAMS, FALSE);
    if (FAILED(hr)) goto done;
    hr = IMFSourceReader_SetStreamSelection(reader, stream, TRUE);
    if (FAILED(hr)) goto done;
    hr = MFCreateMediaType(&type);
    if (FAILED(hr)) goto done;
    IMFMediaType_SetGUID(type, &MF_MT_MAJOR_TYPE, audio ? &MFMediaType_Audio : &MFMediaType_Video);
    IMFMediaType_SetGUID(type, &MF_MT_SUBTYPE, audio ? &MFAudioFormat_PCM : &MFVideoFormat_NV12);
    fprintf(stderr, "MEDIA_STAGE output-type\n");
    hr = IMFSourceReader_SetCurrentMediaType(reader, stream, NULL, type);
    if (FAILED(hr)) goto done;
    fprintf(stderr, "MEDIA_STAGE read-samples\n");
    for (unsigned i = 0; i < 1000; ++i)
    {
        hr = IMFSourceReader_ReadSample(reader, stream, 0, NULL, &flags, &time, &sample);
        if (FAILED(hr)) break;
        if (sample) { ++samples; IMFSample_Release(sample); sample = NULL; }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM) break;
        if (flags & MF_SOURCE_READERF_ERROR) { hr = E_FAIL; break; }
    }
done:
    printf("MEDIA_RESULT kind=%s hr=%08lx samples=%u\n", audio ? "audio" : "video", (unsigned long)hr, samples);
    if (type) IMFMediaType_Release(type);
    if (reader) IMFSourceReader_Release(reader);
    MFShutdown();
    CoUninitialize();
    return FAILED(hr) || !samples;
}
