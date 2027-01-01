// One call per decode over the C libraries' own interfaces, from memory.
#include <openjpeg.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "jbig2.h"

typedef struct { const uint8_t *data; size_t len, at; } Mem;

static OPJ_SIZE_T mem_read(void *to, OPJ_SIZE_T n, void *user) {
  Mem *m = user;
  if (m->at >= m->len) return (OPJ_SIZE_T)-1;
  if (n > m->len - m->at) n = m->len - m->at;
  memcpy(to, m->data + m->at, n);
  m->at += n;
  return n;
}
static OPJ_OFF_T mem_skip(OPJ_OFF_T n, void *user) {
  Mem *m = user;
  if (n < 0) return -1;
  if ((size_t)n > m->len - m->at) n = m->len - m->at;
  m->at += n;
  return n;
}
static OPJ_BOOL mem_seek(OPJ_OFF_T to, void *user) {
  Mem *m = user;
  if (to < 0 || (size_t)to > m->len) return OPJ_FALSE;
  m->at = to;
  return OPJ_TRUE;
}

// Decodes to one byte per sample, interleaved, into a fresh buffer that the
// caller frees with `shim_free`. Components must have the same size.
// Returns 0 on success, 1 on a decoder error, 2 for a layout it leaves out.
int shim_openjpeg(const uint8_t *data, size_t len, uint8_t **out, uint32_t *w, uint32_t *h, uint32_t *n) {
  Mem mem = {data, len, 0};
  int jp2 = len > 12 && !memcmp(data, "\0\0\0\x0cjP  ", 8);
  opj_codec_t *codec = opj_create_decompress(jp2 ? OPJ_CODEC_JP2 : OPJ_CODEC_J2K);
  opj_dparameters_t p;
  opj_set_default_decoder_parameters(&p);
  opj_setup_decoder(codec, &p);
  opj_stream_t *s = opj_stream_create(len < (1 << 20) ? (len ? len : 1) : (1 << 20), OPJ_TRUE);
  opj_stream_set_read_function(s, mem_read);
  opj_stream_set_skip_function(s, mem_skip);
  opj_stream_set_seek_function(s, mem_seek);
  opj_stream_set_user_data(s, &mem, NULL);
  opj_stream_set_user_data_length(s, len);
  opj_image_t *img = NULL;
  int result = 1;
  if (opj_read_header(s, codec, &img) && opj_decode(codec, s, img) && opj_end_decompress(codec, s)) {
    result = 2;
    uint32_t c, same = 1;
    for (c = 0; c < img->numcomps; c++)
      same &= img->comps[c].w == img->comps[0].w && img->comps[c].h == img->comps[0].h && img->comps[c].data != NULL;
    if (same && img->numcomps) {
      size_t count = (size_t)img->comps[0].w * img->comps[0].h, i;
      uint8_t *o = malloc(count * img->numcomps + 1);
      for (c = 0; c < img->numcomps; c++) {
        const OPJ_INT32 *d = img->comps[c].data;
        int bits = img->comps[c].prec, add = img->comps[c].sgnd ? 1 << (bits - 1) : 0;
        int64_t max = ((int64_t)1 << bits) - 1;
        uint8_t *to = o + c;
        if (bits == 8 && !add)
          for (i = 0; i < count; i++, to += img->numcomps) *to = d[i] < 0 ? 0 : d[i] > 255 ? 255 : d[i];
        else
          for (i = 0; i < count; i++, to += img->numcomps) {
            int64_t v = (int64_t)d[i] + add;
            v = v < 0 ? 0 : v > max ? max : v;
            *to = (uint8_t)((v * 255 + max / 2) / max);
          }
      }
      *out = o; *w = img->comps[0].w; *h = img->comps[0].h; *n = img->numcomps;
      result = 0;
    }
  }
  opj_image_destroy(img);
  opj_stream_destroy(s);
  opj_destroy_codec(codec);
  return result;
}

static void quiet(void *d, const char *m, Jbig2Severity s, uint32_t i) { (void)d; (void)m; (void)s; (void)i; }

// Decodes an embedded page with its globals into rows of the image's own
// stride (black = 1). Returns 0 on success.
int shim_jbig2dec(const uint8_t *page, size_t page_len, const uint8_t *globals, size_t globals_len,
                  uint8_t **out, uint32_t *w, uint32_t *h, uint32_t *stride) {
  Jbig2GlobalCtx *g = NULL;
  if (globals_len) {
    Jbig2Ctx *gc = jbig2_ctx_new(NULL, JBIG2_OPTIONS_EMBEDDED, NULL, quiet, NULL);
    jbig2_data_in(gc, globals, globals_len);
    g = jbig2_make_global_ctx(gc);
  }
  Jbig2Ctx *ctx = jbig2_ctx_new(NULL, JBIG2_OPTIONS_EMBEDDED, g, quiet, NULL);
  int result = 1;
  if (jbig2_data_in(ctx, page, page_len) >= 0) {
    jbig2_complete_page(ctx);
    Jbig2Image *img = jbig2_page_out(ctx);
    if (img) {
      size_t n = (size_t)img->stride * img->height;
      *out = malloc(n + 1);
      memcpy(*out, img->data, n);
      *w = img->width; *h = img->height; *stride = img->stride;
      jbig2_release_page(ctx, img);
      result = 0;
    }
  }
  jbig2_ctx_free(ctx);
  if (g) jbig2_global_ctx_free(g);
  return result;
}

void shim_free(uint8_t *p) { free(p); }
