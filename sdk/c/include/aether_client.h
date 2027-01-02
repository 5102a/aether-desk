#ifndef AETHER_CLIENT_H
#define AETHER_CLIENT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct AetherCoreHandle AetherCoreHandle;
typedef struct AetherViewerHandle AetherViewerHandle;
typedef struct AetherTunnelHandle AetherTunnelHandle;

/* Callbacks may run on worker threads before connect returns. Synchronize
 * access to user_data and keep it and callback code alive through disconnect
 * and the return of any callback that called disconnect. Callback strings
 * and frame bytes are borrowed only until that callback returns. */
typedef struct AetherViewerCallbacks {
    void *user_data;
    void (*on_connected_json)(void *user_data, const char *info_json);
    void (*on_video_frame)(
        void *user_data,
        uint64_t frame_id,
        uint32_t display_id,
        const char *codec,
        bool is_keyframe,
        uint64_t timestamp_us,
        const uint8_t *payload,
        size_t payload_len
    );
    void (*on_telemetry_json)(void *user_data, const char *telemetry_json);
    void (*on_clipboard_text)(void *user_data, const char *text);
    void (*on_host_notice)(void *user_data, uint8_t level, const char *message);
    void (*on_disconnected)(void *user_data, const char *reason);
} AetherViewerCallbacks;

/* Free each non-NULL char * result and each error string exactly once with
 * aether_string_free. An optional err_out is overwritten on every call, so
 * release its previous value before reuse. Destroy/disconnect each owned
 * handle once, after all other calls using that handle have finished. */
void aether_string_free(char *ptr);
uint16_t aether_protocol_version(void);
char *aether_sdk_version(void);

void aether_map_viewport_point(
    float touch_x,
    float touch_y,
    float viewport_w,
    float viewport_h,
    float video_w,
    float video_h,
    float *out_x,
    float *out_y
);

char *aether_parse_pair_uri_json(const char *uri);

AetherCoreHandle *aether_core_create(
    const char *data_dir,
    const char *device_name,
    char **err_out
);
void aether_core_destroy(AetherCoreHandle *core);
char *aether_core_local_endpoint_id(const AetherCoreHandle *core);

/* For probe, viewer and tunnel calls with multi-relay runtimes, pass relay
 * URLs in priority order. Only a token without separators is shared. A token
 * list is positional: empty and missing slots have no credential. Commas,
 * semicolons, CR, LF and CRLF separate slots. Preserve leading and trailing
 * separators, including line breaks. CRLF counts as one separator. */
char *aether_core_probe_host_json(
    const AetherCoreHandle *core,
    const char *host_id,
    const char *direct_addr,
    const char *relay_url,
    const char *relay_token
);

AetherViewerHandle *aether_viewer_connect(
    const AetherCoreHandle *core,
    const char *host_id,
    const char *direct_addr,
    const char *relay_url,
    const char *relay_token,
    const char *quality_preset,
    uint16_t target_fps,
    bool view_only,
    AetherViewerCallbacks callbacks,
    char **err_out
);

void aether_viewer_send_pointer_move(
    const AetherViewerHandle *viewer,
    uint32_t display_id,
    float x,
    float y,
    int16_t dx,
    int16_t dy
);

void aether_viewer_send_mouse_button(
    const AetherViewerHandle *viewer,
    uint32_t display_id,
    float x,
    float y,
    const char *button,
    bool pressed
);

void aether_viewer_send_mouse_wheel(
    const AetherViewerHandle *viewer,
    uint32_t display_id,
    float x,
    float y,
    float delta_x,
    float delta_y
);

void aether_viewer_send_key(
    const AetherViewerHandle *viewer,
    uint16_t hid_usage,
    bool pressed
);

void aether_viewer_select_display(const AetherViewerHandle *viewer, uint32_t display_id);
void aether_viewer_request_keyframe(const AetherViewerHandle *viewer, uint32_t display_id);
void aether_viewer_disconnect(AetherViewerHandle *viewer);

AetherTunnelHandle *aether_tunnel_connect(
    const AetherCoreHandle *core,
    const char *host_id,
    const char *direct_addr,
    const char *relay_url,
    const char *relay_token,
    char **err_out
);

char *aether_tunnel_run_exec(
    const AetherTunnelHandle *tunnel,
    const char *command,
    char **err_out
);

char *aether_tunnel_fs_list_json(
    const AetherTunnelHandle *tunnel,
    const char *path,
    char **err_out
);

char *aether_tunnel_query_audit_json(
    const AetherTunnelHandle *tunnel,
    uint32_t limit,
    char **err_out
);

void aether_tunnel_disconnect(AetherTunnelHandle *tunnel);

#ifdef __cplusplus
}
#endif

#endif /* AETHER_CLIENT_H */
