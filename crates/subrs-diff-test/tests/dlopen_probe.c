#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef void *(*lib_init_fn)(void);
typedef void (*lib_done_fn)(void *);
typedef void *(*ren_init_fn)(void *);
typedef void (*ren_done_fn)(void *);
typedef void (*set_size_fn)(void *, int, int);
typedef void *(*new_track_fn)(void *);
typedef void (*free_track_fn)(void *);
typedef void *(*render_fn)(void *, void *, long long, int *);
typedef int (*ver_fn)(void);

int main(void) {
    const char *path = "./target/release/libass.so.9";
    void *h = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!h) {
        fprintf(stderr, "dlopen failed: %s\n", dlerror());
        return 1;
    }

    ver_fn ver = (ver_fn)dlsym(h, "ass_library_version");
    lib_init_fn lib_init = (lib_init_fn)dlsym(h, "ass_library_init");
    lib_done_fn lib_done = (lib_done_fn)dlsym(h, "ass_library_done");
    ren_init_fn ren_init = (ren_init_fn)dlsym(h, "ass_renderer_init");
    ren_done_fn ren_done = (ren_done_fn)dlsym(h, "ass_renderer_done");
    set_size_fn set_size = (set_size_fn)dlsym(h, "ass_set_frame_size");
    new_track_fn new_track = (new_track_fn)dlsym(h, "ass_new_track");
    free_track_fn free_track = (free_track_fn)dlsym(h, "ass_free_track");
    render_fn render = (render_fn)dlsym(h, "ass_render_frame");

    if (!ver || !lib_init || !lib_done || !ren_init || !ren_done ||
        !set_size || !new_track || !free_track || !render) {
        fprintf(stderr, "missing required symbol in %s\n", path);
        dlclose(h);
        return 2;
    }

    printf("ass_library_version = 0x%x\n", ver());
    void *lib = lib_init();
    void *ren = ren_init(lib);
    set_size(ren, 1280, 720);
    void *track = new_track(lib);
    int change = -1;
    (void)render(ren, track, 0, &change);

    FILE *maps = fopen("/proc/self/maps", "r");
    if (!maps) {
        perror("fopen /proc/self/maps");
        return 3;
    }
    char line[1024];
    int bad = 0;
    while (fgets(line, sizeof(line), maps)) {
        if (strcasestr(line, "libfreetype") ||
            strcasestr(line, "libharfbuzz") ||
            strcasestr(line, "libfribidi") ||
            strcasestr(line, "libfontconfig")) {
            fprintf(stderr, "FORBIDDEN C LIBRARY LOADED: %s", line);
            bad = 1;
        }
    }
    fclose(maps);

    free_track(track);
    ren_done(ren);
    lib_done(lib);
    dlclose(h);

    if (bad) {
        return 4;
    }
    printf("dlopen_probe PASS: zero C font/shaping libraries loaded\n");
    return 0;
}
