#ifndef RESONATE_EMBEDDING_H
#define RESONATE_EMBEDDING_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RESONATE_EMBEDDING_ABI_VERSION 1u

typedef struct ResonateEmbeddingConfig {
    uint32_t struct_size;
    uint32_t abi_version;
    const uint8_t* content_root_utf8;
    size_t content_root_len;
} ResonateEmbeddingConfig;

uint32_t resonate_embedding_abi_version(void);

#ifdef __cplusplus
}
#endif

#endif
