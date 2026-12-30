#include "hue_image.h"

#include <limits.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <wincodec.h>

typedef IStream *(__stdcall *hue_sh_create_mem_stream_fn)(const BYTE *, UINT);
typedef HRESULT (__stdcall *hue_co_initialize_ex_fn)(LPVOID, DWORD);
typedef HRESULT (__stdcall *hue_co_create_instance_fn)(REFCLSID, LPUNKNOWN, DWORD,
                                                       REFIID, LPVOID *);
typedef void (__stdcall *hue_co_uninitialize_fn)(void);

static const CLSID hue_clsid_wic_factory =
    {0xcacaf262, 0x9370, 0x4615, {0xa1, 0x3b, 0x9f, 0x82, 0x59, 0x6a, 0x4b, 0x0f}};
static const CLSID hue_clsid_wic_factory2 =
    {0x317d06e8, 0x5f24, 0x433d, {0xbd, 0xf7, 0x79, 0xce, 0x68, 0xd8, 0xab, 0xc2}};
static const IID hue_iid_wic_factory =
    {0xec5ec8a9, 0xc395, 0x4314, {0x9c, 0x77, 0x54, 0xd7, 0xa9, 0x35, 0xff, 0x70}};
static const GUID hue_wic_pixel_format_rgba =
    {0xf5c7ad2d, 0x6a8d, 0x43dd, {0xa7, 0xa8, 0xa2, 0x99, 0x35, 0x26, 0x1a, 0xe9}};

#define HUE_IMAGE_FILE_LIMIT (128u * 1024u * 1024u)
#define HUE_IMAGE_DIMENSION_LIMIT 16384u

typedef struct hue_image_runtime {
    HMODULE ole32;
    HMODULE shlwapi;
    hue_co_initialize_ex_fn initialize;
    hue_co_create_instance_fn create_instance;
    hue_co_uninitialize_fn uninitialize;
    hue_sh_create_mem_stream_fn create_stream;
    uint32_t com_started;
} hue_image_runtime_t;

static int32_t hue_image_runtime_open(hue_image_runtime_t *runtime)
{
    HRESULT hr;
    if (!runtime) return RHI_ERROR_INVALID_ARGUMENT;
    memset(runtime, 0, sizeof(*runtime));
    runtime->ole32 = LoadLibraryW(L"ole32.dll");
    runtime->shlwapi = LoadLibraryW(L"shlwapi.dll");
    if (!runtime->ole32 || !runtime->shlwapi) return RHI_ERROR_UNSUPPORTED;
    {
        FARPROC entry;
        entry = GetProcAddress(runtime->ole32, "CoInitializeEx");
        memcpy(&runtime->initialize, &entry, sizeof(runtime->initialize));
        entry = GetProcAddress(runtime->ole32, "CoCreateInstance");
        memcpy(&runtime->create_instance, &entry, sizeof(runtime->create_instance));
    }
    runtime->uninitialize = (hue_co_uninitialize_fn)GetProcAddress(runtime->ole32, "CoUninitialize");
    {
        FARPROC entry = GetProcAddress(runtime->shlwapi, "SHCreateMemStream");
        memcpy(&runtime->create_stream, &entry, sizeof(runtime->create_stream));
    }
    if (!runtime->initialize || !runtime->create_instance || !runtime->uninitialize ||
        !runtime->create_stream) return RHI_ERROR_UNSUPPORTED;
    hr = runtime->initialize(NULL, COINIT_MULTITHREADED);
    if (SUCCEEDED(hr)) runtime->com_started = 1;
    else if (hr != RPC_E_CHANGED_MODE) return RHI_ERROR_UNSUPPORTED;
    return RHI_OK;
}

static void hue_image_runtime_close(hue_image_runtime_t *runtime)
{
    if (!runtime) return;
    if (runtime->com_started && runtime->uninitialize) runtime->uninitialize();
    if (runtime->shlwapi) FreeLibrary(runtime->shlwapi);
    if (runtime->ole32) FreeLibrary(runtime->ole32);
    memset(runtime, 0, sizeof(*runtime));
}

static int32_t hue_image_decode_stream(hue_image_runtime_t *runtime, IStream *stream,
                                       hue_image_pixels_t *out)
{
    IWICImagingFactory *factory = NULL;
    IWICBitmapDecoder *decoder = NULL;
    IWICBitmapFrameDecode *frame = NULL;
    IWICFormatConverter *converter = NULL;
    HRESULT hr;
    UINT width = 0, height = 0;
    size_t stride, bytes;
    int32_t status = RHI_ERROR_UNSUPPORTED;

    hr = runtime->create_instance(&hue_clsid_wic_factory, NULL, CLSCTX_INPROC_SERVER,
                                  &hue_iid_wic_factory, (void **)&factory);
    if (FAILED(hr)) hr = runtime->create_instance(&hue_clsid_wic_factory2, NULL,
                                                   CLSCTX_INPROC_SERVER, &hue_iid_wic_factory,
                                                   (void **)&factory);
    if (FAILED(hr)) goto done;
    hr = factory->lpVtbl->CreateDecoderFromStream(
        factory, stream, NULL, WICDecodeMetadataCacheOnLoad, &decoder);
    if (FAILED(hr)) goto done;
    hr = decoder->lpVtbl->GetFrame(decoder, 0, &frame);
    if (FAILED(hr)) goto done;
    hr = factory->lpVtbl->CreateFormatConverter(factory, &converter);
    if (FAILED(hr)) goto done;
    hr = converter->lpVtbl->Initialize(
        converter, (IWICBitmapSource *)frame, &hue_wic_pixel_format_rgba,
        WICBitmapDitherTypeNone, NULL, 0.0, WICBitmapPaletteTypeCustom);
    if (FAILED(hr)) goto done;
    hr = converter->lpVtbl->GetSize(converter, &width, &height);
    if (FAILED(hr) || width == 0 || height == 0 ||
        width > HUE_IMAGE_DIMENSION_LIMIT || height > HUE_IMAGE_DIMENSION_LIMIT)
        goto done;
    stride = (size_t)width * 4u;
    if (stride > SIZE_MAX / (size_t)height)
        { status = RHI_ERROR_LIMIT; goto done; }
    bytes = stride * (size_t)height;
    if (bytes > HUE_IMAGE_FILE_LIMIT) { status = RHI_ERROR_LIMIT; goto done; }
    out->rgba8 = (uint8_t *)malloc(bytes);
    if (!out->rgba8) { status = RHI_ERROR_OUT_OF_MEMORY; goto done; }
    hr = converter->lpVtbl->CopyPixels(converter, NULL, (UINT)stride, (UINT)bytes, out->rgba8);
    if (FAILED(hr)) {
        free(out->rgba8);
        out->rgba8 = NULL;
        goto done;
    }
    out->width = width;
    out->height = height;
    out->size = bytes;
    status = RHI_OK;
done:
    if (converter) converter->lpVtbl->Release(converter);
    if (frame) frame->lpVtbl->Release(frame);
    if (decoder) decoder->lpVtbl->Release(decoder);
    if (factory) factory->lpVtbl->Release(factory);
    return status;
}

int32_t hue_image_decode_bytes(const uint8_t *bytes, uint64_t size,
                               hue_image_pixels_t *out)
{
    hue_image_runtime_t runtime;
    IStream *stream = NULL;
    int32_t status;
    if (!out || !bytes || size == 0 || size > HUE_IMAGE_FILE_LIMIT || size > UINT_MAX)
        return RHI_ERROR_INVALID_ARGUMENT;
    memset(out, 0, sizeof(*out));
    status = hue_image_runtime_open(&runtime);
    if (status != RHI_OK) { hue_image_runtime_close(&runtime); return status; }
    stream = runtime.create_stream(bytes, (UINT)size);
    if (!stream) status = RHI_ERROR_OUT_OF_MEMORY;
    else {
        status = hue_image_decode_stream(&runtime, stream, out);
        stream->lpVtbl->Release(stream);
    }
    hue_image_runtime_close(&runtime);
    return status;
}

static int32_t hue_image_read_file(const char *path, uint8_t **bytes, uint64_t *size)
{
    WCHAR *wide = NULL;
    HANDLE file = INVALID_HANDLE_VALUE;
    LARGE_INTEGER length;
    DWORD read = 0;
    int count;
    int32_t status = RHI_ERROR_INVALID_ARGUMENT;
    if (!path || !*path || !bytes || !size) return status;
    count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (!count) return status;
    wide = (WCHAR *)malloc((size_t)count * sizeof(*wide));
    if (!wide) return RHI_ERROR_OUT_OF_MEMORY;
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, count)) goto done;
    file = CreateFileW(wide, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                       FILE_ATTRIBUTE_NORMAL | FILE_FLAG_SEQUENTIAL_SCAN, NULL);
    if (file == INVALID_HANDLE_VALUE || !GetFileSizeEx(file, &length) || length.QuadPart <= 0 ||
        (uint64_t)length.QuadPart > HUE_IMAGE_FILE_LIMIT) {
        status = length.QuadPart > HUE_IMAGE_FILE_LIMIT ? RHI_ERROR_LIMIT : RHI_ERROR_INVALID_ARGUMENT;
        goto done;
    }
    *bytes = (uint8_t *)malloc((size_t)length.QuadPart);
    if (!*bytes) { status = RHI_ERROR_OUT_OF_MEMORY; goto done; }
    if (!ReadFile(file, *bytes, (DWORD)length.QuadPart, &read, NULL) ||
        read != (DWORD)length.QuadPart) { free(*bytes); *bytes = NULL; goto done; }
    *size = (uint64_t)length.QuadPart;
    status = RHI_OK;
done:
    if (file != INVALID_HANDLE_VALUE) CloseHandle(file);
    free(wide);
    return status;
}

int32_t hue_image_decode_file(const char *path, hue_image_pixels_t *out)
{
    uint8_t *bytes = NULL;
    uint64_t size = 0;
    int32_t status;
    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    memset(out, 0, sizeof(*out));
    status = hue_image_read_file(path, &bytes, &size);
    if (status != RHI_OK) return status;
    status = hue_image_decode_bytes(bytes, size, out);
    free(bytes);
    return status;
}

void hue_image_free(hue_image_pixels_t *image)
{
    if (!image) return;
    free(image->rgba8);
    memset(image, 0, sizeof(*image));
}

int32_t hue_image_load_texture(void *device, const uint8_t *bytes, uint64_t size,
                               rhi_texture_t *out, uint32_t *width, uint32_t *height)
{
    hue_image_pixels_t image = {0};
    rhi_texture_desc_t desc;
    int32_t status;
    if (!device || !out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = 0;
    status = hue_image_decode_bytes(bytes, size, &image);
    if (status != RHI_OK) return status;
    desc.width = image.width;
    desc.height = image.height;
    desc.rgba8 = image.rgba8;
    status = rhi_create_texture((rhi_t *)device, &desc, out);
    if (status == RHI_OK) {
        if (width) *width = image.width;
        if (height) *height = image.height;
    }
    hue_image_free(&image);
    return status;
}

int32_t hue_image_load_texture_file(void *device, const char *path,
                                    rhi_texture_t *out, uint32_t *width, uint32_t *height)
{
    hue_image_pixels_t image = {0};
    rhi_texture_desc_t desc;
    int32_t status;
    if (!device || !path || !out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = 0;
    status = hue_image_decode_file(path, &image);
    if (status != RHI_OK) return status;
    desc.width = image.width;
    desc.height = image.height;
    desc.rgba8 = image.rgba8;
    status = rhi_create_texture((rhi_t *)device, &desc, out);
    if (status == RHI_OK) {
        if (width) *width = image.width;
        if (height) *height = image.height;
    }
    hue_image_free(&image);
    return status;
}

#else
int32_t hue_image_decode_bytes(const uint8_t *bytes, uint64_t size, hue_image_pixels_t *out)
{ (void)bytes; (void)size; (void)out; return RHI_ERROR_UNSUPPORTED; }
int32_t hue_image_decode_file(const char *path, hue_image_pixels_t *out)
{ (void)path; (void)out; return RHI_ERROR_UNSUPPORTED; }
void hue_image_free(hue_image_pixels_t *image)
{ if (image) { free(image->rgba8); memset(image, 0, sizeof(*image)); } }
int32_t hue_image_load_texture(void *device, const uint8_t *bytes, uint64_t size,
                               rhi_texture_t *out, uint32_t *width, uint32_t *height)
{ (void)device; (void)bytes; (void)size; (void)out; (void)width; (void)height; return RHI_ERROR_UNSUPPORTED; }
int32_t hue_image_load_texture_file(void *device, const char *path,
                                    rhi_texture_t *out, uint32_t *width, uint32_t *height)
{ (void)device; (void)path; (void)out; (void)width; (void)height; return RHI_ERROR_UNSUPPORTED; }
#endif
