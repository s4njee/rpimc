/* Preloaded into the Streetlight viewer by streetlight-build.sh's launcher.
 *
 * GTK before 4.22 asks EGL for a configuration without naming an API, which
 * by the EGL specification means OpenGL ES 1. A Mesa built without ES 1 has
 * none, so GTK gives up on GL ("No EGL configuration available") and can no
 * longer show the hardware decoder's frames. This names OpenGL ES 2, as newer
 * GTK does itself. GTK calls EGL through libepoxy's function pointers, so
 * replacing the one pointer is enough.
 */
#include <dlfcn.h>
#include <epoxy/egl.h>
#include <stdlib.h>
#include <string.h>

#define MAX_ATTRS 64

static EGLBoolean EPOXY_CALLSPEC choose_config(EGLDisplay display, const EGLint *attrs,
                                               EGLConfig *configs, EGLint size, EGLint *count)
{
    static PFNEGLCHOOSECONFIGPROC real;
    EGLint with_api[MAX_ATTRS + 3];
    int n = 0;

    if (!real) {
        /* Not through epoxy: its resolver would come back to this function. */
        void *egl = dlopen("libEGL.so.1", RTLD_LAZY);
        real = egl ? (PFNEGLCHOOSECONFIGPROC)dlsym(egl, "eglChooseConfig") : NULL;
        if (!real)
            return EGL_FALSE;
    }
    while (attrs && attrs[n] != EGL_NONE) {
        if (attrs[n] == EGL_RENDERABLE_TYPE || n + 2 > MAX_ATTRS)
            return real(display, attrs, configs, size, count);
        n += 2;
    }
    if (n)
        memcpy(with_api, attrs, n * sizeof *attrs);
    with_api[n] = EGL_RENDERABLE_TYPE;
    with_api[n + 1] = EGL_OPENGL_ES2_BIT;
    with_api[n + 2] = EGL_NONE;
    return real(display, with_api, configs, size, count);
}

__attribute__((constructor)) static void install(void)
{
    /* For the viewer alone, not WebKit's processes. */
    unsetenv("LD_PRELOAD");
    epoxy_eglChooseConfig = choose_config;
}
