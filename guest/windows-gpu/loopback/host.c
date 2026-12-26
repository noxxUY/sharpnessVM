/* Host half: UTM's generated Neptune decoder calling the Direct3D of Windows itself. */
#include "neptune-protocol/npt_protocol_host.h"

static struct { void *obj; npt_object_type type; } objects[256];
static uint8_t temp[TEMP_SIZE];

void *npt_cs_handle_lookup(struct npt_dispatch_context *c, npt_object_id id, npt_object_type type)
{
    (void)type;
    if (!id) return NULL;
    if (id < 256 && objects[id].obj) return objects[id].obj;
    c->decoder->handle_miss = true;
    return NULL;
}
void npt_cs_handle_register_guest_id(struct npt_dispatch_context *c, uint64_t id, void *obj, npt_object_type type)
{
    (void)c;
    if (id && id < 256) { objects[id].obj = obj; objects[id].type = type; }
}
void npt_cs_handle_register_failed_guest_id(struct npt_dispatch_context *c, uint64_t id) { (void)c; (void)id; }
void npt_cs_handle_register_canonical_guest_id(struct npt_dispatch_context *c, uint64_t id, void *obj, npt_object_type type, struct npt_wire_object_ref *ref)
{
    memset(ref, 0, sizeof *ref);
    if (!obj) return;
    npt_cs_handle_register_guest_id(c, id, obj, type);
    ref->id = ref->primary_id = id;
    ref->type = type;
}

static HRESULT create11(struct npt_dispatch_context *c, struct npt_command_D3D11CreateDevice *a)
{
    (void)c;
    return D3D11CreateDevice(a->pAdapter, a->DriverType, 0, a->Flags, a->pFeatureLevels, a->FeatureLevels, a->SDKVersion,
                             a->ppDevice, a->pFeatureLevel, a->ppImmediateContext);
}
static HRESULT create12(struct npt_dispatch_context *c, struct npt_command_D3D12CreateDevice *a)
{
    (void)c;
    return D3D12CreateDevice(a->pAdapter, a->MinimumFeatureLevel, a->riid, a->ppDevice);
}

int host_execute(const void *cmd, size_t size, void *reply, size_t cap)
{
    static struct npt_dispatch_toplevel_overrides top;
    top.D3D11CreateDevice = create11;
    top.D3D12CreateDevice = create12;
    struct npt_cs_decoder dec = { .cur = cmd, .end = (const uint8_t *)cmd + size, .temp = temp };
    struct npt_cs_encoder enc = { .cur = reply, .end = (uint8_t *)reply + cap };
    struct npt_dispatch_context ctx = { .decoder = &dec, .encoder = &enc, .toplevel_dispatch_overrides = &top };
    npt_dispatch_command(&ctx);
    return dec.fatal || enc.fatal ? -1 : (int)(enc.cur - (uint8_t *)reply);
}

bool host_read_pixels(uint64_t context, uint64_t texture, uint32_t w, uint32_t h, uint32_t out[4])
{
    void *c = objects[context].obj, *t = objects[texture].obj;
    D3D11_MAPPED_SUBRESOURCE m = { 0 };
    PFN_ID3D11DeviceContext_Map map = NPT_COM_VTBL_FUNC(PFN_ID3D11DeviceContext_Map, npt_com_vtable(c), NPT_VTBL_ID3D11DeviceContext_Map);
    PFN_ID3D11DeviceContext_Unmap unmap = NPT_COM_VTBL_FUNC(PFN_ID3D11DeviceContext_Unmap, npt_com_vtable(c), NPT_VTBL_ID3D11DeviceContext_Unmap);
    if (FAILED(map(c, t, 0, D3D11_MAP_READ, 0, &m))) return false;
    for (int i = 0; i < 4; i++)
        out[i] = *(uint32_t *)((uint8_t *)m.pData + (size_t)m.RowPitch * (h / 4 + (i / 2) * h / 2) + 4 * (w / 4 + (i % 2) * w / 2));
    unmap(c, t, 0);
    return true;
}
