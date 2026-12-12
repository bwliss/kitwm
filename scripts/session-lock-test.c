// Minimal ext-session-lock client used to exercise Kit's lock path.
// It fills the output with a solid colour and stays locked until killed.

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/memfd.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <wayland-client.h>

#include "ext-session-lock-v1-client-protocol.h"

static int running = 1;

static void on_signal(int signal) {
    (void)signal;
    running = 0;
}

struct state {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct wl_output *output;
    struct ext_session_lock_manager_v1 *manager;
    struct ext_session_lock_v1 *lock;
    struct ext_session_lock_surface_v1 *surface;
    struct wl_surface *wl_surface;
    struct wl_buffer *buffer;
    void *pixels;
    size_t pixels_size;
    uint32_t width;
    uint32_t height;
};

static void buffer_release(void *data, struct wl_buffer *buffer) {
    (void)data;
    (void)buffer;
}
static const struct wl_buffer_listener buffer_listener = {.release = buffer_release};

static void draw(struct state *state) {
    if (state->width == 0 || state->height == 0 || state->shm == NULL) {
        return;
    }
    if (state->buffer != NULL) {
        wl_buffer_destroy(state->buffer);
        munmap(state->pixels, state->pixels_size);
        state->buffer = NULL;
        state->pixels = NULL;
    }
    int stride = (int)state->width * 4;
    state->pixels_size = (size_t)stride * state->height;
    int fd = (int)syscall(SYS_memfd_create, "kit-lock", MFD_CLOEXEC);
    if (fd < 0) { perror("memfd_create"); return; }
    if (ftruncate(fd, (off_t)state->pixels_size) < 0) { perror("ftruncate"); close(fd); return; }
    state->pixels = mmap(NULL, state->pixels_size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (state->pixels == MAP_FAILED) { perror("mmap"); close(fd); return; }
    uint32_t *pixels = state->pixels;
    for (uint32_t y = 0; y < state->height; y++) {
        for (uint32_t x = 0; x < state->width; x++) {
            // Dark blue field with a lighter band so the lock surface is
            // unmistakable in a screenshot.
            uint32_t value = (y > state->height / 3 && y < state->height / 2) ? 0xff4a5a70 : 0xff1b2230;
            pixels[y * state->width + x] = value;
        }
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(state->shm, fd, (int32_t)state->pixels_size);
    state->buffer = wl_shm_pool_create_buffer(pool, 0, (int32_t)state->width, (int32_t)state->height, stride, WL_SHM_FORMAT_XRGB8888);
    wl_buffer_add_listener(state->buffer, &buffer_listener, state);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_surface_attach(state->wl_surface, state->buffer, 0, 0);
    wl_surface_damage_buffer(state->wl_surface, 0, 0, (int32_t)state->width, (int32_t)state->height);
    wl_surface_commit(state->wl_surface);
}

static void lock_surface_configure(void *data, struct ext_session_lock_surface_v1 *surface,
                                   uint32_t serial, uint32_t width, uint32_t height) {
    struct state *state = data;
    ext_session_lock_surface_v1_ack_configure(surface, serial);
    state->width = width;
    state->height = height;
    draw(state);
}
static const struct ext_session_lock_surface_v1_listener lock_surface_listener = {
    .configure = lock_surface_configure,
};

static void lock_locked(void *data, struct ext_session_lock_v1 *lock) {
    (void)data;
    (void)lock;
    fprintf(stderr, "session locked\n");
}
static void lock_finished(void *data, struct ext_session_lock_v1 *lock) {
    (void)data;
    (void)lock;
    fprintf(stderr, "lock finished\n");
    running = 0;
}
static const struct ext_session_lock_v1_listener lock_listener = {
    .locked = lock_locked,
    .finished = lock_finished,
};

static void registry_global(void *data, struct wl_registry *registry, uint32_t name,
                            const char *interface, uint32_t version) {
    struct state *state = data;
    if (strcmp(interface, wl_compositor_interface.name) == 0) {
        state->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, version < 4 ? version : 4);
    } else if (strcmp(interface, wl_shm_interface.name) == 0) {
        state->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    } else if (strcmp(interface, wl_output_interface.name) == 0 && state->output == NULL) {
        state->output = wl_registry_bind(registry, name, &wl_output_interface, version < 4 ? version : 4);
    } else if (strcmp(interface, ext_session_lock_manager_v1_interface.name) == 0) {
        state->manager = wl_registry_bind(registry, name, &ext_session_lock_manager_v1_interface, 1);
    }
}
static void registry_remove(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data; (void)registry; (void)name;
}
static const struct wl_registry_listener registry_listener = {
    .global = registry_global,
    .global_remove = registry_remove,
};

int main(void) {
    signal(SIGTERM, on_signal);
    signal(SIGINT, on_signal);
    struct state state = {0};
    state.display = wl_display_connect(NULL);
    if (state.display == NULL) {
        fprintf(stderr, "cannot connect to Wayland display\n");
        return 1;
    }
    state.registry = wl_display_get_registry(state.display);
    wl_registry_add_listener(state.registry, &registry_listener, &state);
    wl_display_roundtrip(state.display);
    if (state.compositor == NULL || state.shm == NULL || state.output == NULL || state.manager == NULL) {
        fprintf(stderr, "missing required globals\n");
        return 1;
    }
    state.lock = ext_session_lock_manager_v1_lock(state.manager);
    ext_session_lock_v1_add_listener(state.lock, &lock_listener, &state);
    state.wl_surface = wl_compositor_create_surface(state.compositor);
    state.surface = ext_session_lock_v1_get_lock_surface(state.lock, state.wl_surface, state.output);
    ext_session_lock_surface_v1_add_listener(state.surface, &lock_surface_listener, &state);
    wl_display_roundtrip(state.display);
    while (running && wl_display_dispatch(state.display) != -1) {
    }
    return 0;
}
