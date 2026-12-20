#include <jxl/encode.h>
#include <hwy/targets.h>

typedef int (*VisorJxlWrite)(void *, const uint8_t *, size_t);

extern "C" int visor_encode_wake_jxl(const uint8_t *pixels, size_t size, uint32_t width,
                          uint32_t height, VisorJxlWrite write, void *context) {
#if defined(__MINGW32__) && !defined(__clang__)
    // WinLibs GCC can misalign AVX spills on the libjxl grayscale path.
    static const bool setup = [] {
        hwy::DisableTargets(HWY_AVX2 | HWY_AVX3 | HWY_AVX3_DL | HWY_AVX3_ZEN4 | HWY_AVX3_SPR);
        return true;
    }();
    (void)setup;
#endif
    JxlEncoder *encoder = JxlEncoderCreate(NULL);
    if (encoder == NULL) {
        return 0;
    }

    int ok = 0;
    JxlEncoderStatus status;
    JxlBasicInfo info;
    JxlEncoderInitBasicInfo(&info);
    info.xsize = width;
    info.ysize = height;
    info.bits_per_sample = 8;
    info.num_color_channels = 1;

    JxlColorEncoding color;
    JxlColorEncodingSetToSRGB(&color, JXL_TRUE);
    const JxlPixelFormat format = {1, JXL_TYPE_UINT8, JXL_NATIVE_ENDIAN, 0};

    JxlEncoderFrameSettings *settings = JxlEncoderFrameSettingsCreate(encoder, NULL);
    if (settings == NULL ||
        JxlEncoderSetBasicInfo(encoder, &info) != JXL_ENC_SUCCESS ||
        JxlEncoderSetColorEncoding(encoder, &color) != JXL_ENC_SUCCESS ||
        JxlEncoderSetFrameDistance(settings, 1.0f) != JXL_ENC_SUCCESS ||
        JxlEncoderFrameSettingsSetOption(settings, JXL_ENC_FRAME_SETTING_EFFORT, 4) != JXL_ENC_SUCCESS ||
        JxlEncoderAddImageFrame(settings, &format, pixels, size) != JXL_ENC_SUCCESS) {
        goto done;
    }

    JxlEncoderCloseInput(encoder);
    do {
        uint8_t chunk[16384];
        uint8_t *next = chunk;
        size_t available = sizeof(chunk);
        status = JxlEncoderProcessOutput(encoder, &next, &available);
        if (status == JXL_ENC_ERROR || !write(context, chunk, sizeof(chunk) - available)) {
            goto done;
        }
    } while (status == JXL_ENC_NEED_MORE_OUTPUT);
    ok = status == JXL_ENC_SUCCESS;

done:
    JxlEncoderDestroy(encoder);
    return ok;
}
