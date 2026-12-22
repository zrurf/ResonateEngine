#ifndef RESONATE_EMBEDDING_H
#define RESONATE_EMBEDDING_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Embedding ABI version. Unpublished iterations keep version 1. */
#define RESONATE_EMBEDDING_ABI_VERSION 1u

/* Versioned configuration passed by platform wrappers to the native runtime. */
typedef struct ResonateEmbeddingConfig {
    uint32_t struct_size;
    uint32_t abi_version;
    const uint8_t* content_root_utf8;
    size_t content_root_len;
} ResonateEmbeddingConfig;

/* Returns the embedding ABI version implemented by the linked native runtime. */
uint32_t resonate_embedding_abi_version(void);

#ifdef __cplusplus
}
#endif

#endif /* RESONATE_EMBEDDING_H */
