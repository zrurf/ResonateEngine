#include <jni.h>
#include <android/log.h>
#include <android/native_window.h>
#include <android/native_window_jni.h>
#include <stdint.h>
#include <string.h>

void* resonate_android_window_from_surface(void* env, void* surface) {
    return (void*)ANativeWindow_fromSurface((JNIEnv*)env, (jobject)surface);
}

void resonate_android_window_release(void* window) {
    if (window != NULL) {
        ANativeWindow_release((ANativeWindow*)window);
    }
}

int32_t resonate_android_copy_string(void* env, void* java_str, char* out, int32_t capacity) {
    if (env == NULL || java_str == NULL) {
        return -1;
    }
    JNIEnv* jni = (JNIEnv*)env;
    jstring java_string = (jstring)java_str;
    const char* utf = (*jni)->GetStringUTFChars(jni, java_string, NULL);
    if (utf == NULL) {
        return -1;
    }
    size_t length = strlen(utf) + 1;
    if (out == NULL || capacity <= 0) {
        (*jni)->ReleaseStringUTFChars(jni, java_string, utf);
        return (int32_t)length;
    }
    if (length > (size_t)capacity) {
        (*jni)->ReleaseStringUTFChars(jni, java_string, utf);
        return -(int32_t)length;
    }
    memcpy(out, utf, length);
    (*jni)->ReleaseStringUTFChars(jni, java_string, utf);
    return (int32_t)length;
}

void resonate_android_log_write(int32_t priority, const char* tag, const char* message) {
    __android_log_write(priority, tag, message);
}
