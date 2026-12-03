#pragma once

#include <stddef.h>  // IWYU pragma: keep
#include <stdint.h>

#include "nvim/macros_defs.h"

#define SHA256_BUFFER_SIZE 64
#define SHA256_SUM_SIZE    32
#define SHA256_HEX_SIZE    (SHA256_SUM_SIZE * 2)

typedef struct {
  uint32_t total[2];
  uint32_t state[8];
  uint8_t buffer[SHA256_BUFFER_SIZE];
} context_sha256_T;

EXTERN_EXPORT(void, sha256_start)(context_sha256_T *ctx);
EXTERN_EXPORT(void, sha256_update)(context_sha256_T *ctx, const uint8_t *input, size_t length);
EXTERN_EXPORT(void, sha256_finish)(context_sha256_T *ctx, uint8_t digest[SHA256_SUM_SIZE]);
/// Compatibility export returning a NUL-terminated digest in reusable storage.
EXTERN_EXPORT(const char *, sha256_bytes)(const uint8_t *restrict input, size_t len,
                                          const uint8_t *restrict salt, size_t salt_len);

/// Writes the hex digest into the caller's buffer.
void rustvim_sha256_hex(const uint8_t *input, size_t len, const uint8_t *salt, size_t salt_len,
                        char output[SHA256_HEX_SIZE]);
