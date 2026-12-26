/* Guest half: the encoder of UTM's Windows driver (Mesa fork), fed with calls an application would make. */
#include "neptune-protocol/npt_protocol_guest_cs.h"
#include "neptune-protocol/npt_protocol_directx_types.h"
#include "neptune-protocol/npt_protocol_common_types.h"
#include "neptune-protocol/npt_protocol_guest_structs.h"
#include "neptune-protocol/npt_protocol_guest_toplevel.h"
#include "neptune-protocol/npt_protocol_guest_id3d11device.h"
#include "neptune-protocol/npt_protocol_guest_id3d11devicecontext.h"
#include "neptune-protocol/npt_protocol_guest_id3d12device.h"
#include "neptune-protocol/npt_protocol_guest_id3d12descriptorheap.h"

static uint64_t next_id = 1;
static bool refused;
bool npt_quiet;
uint64_t npt_com_allocate_next_id(void) { return next_id++; }

struct npt_cs_encoder *npt_ring_submit_command_init(struct npt_ring *r, struct npt_ring_submit_command *s, void *cmd, size_t size, size_t reply)
{
    (void)r;
    memset(s, 0, sizeof *s);
    s->cmd = cmd; s->size = size; s->reply_size = reply;
    s->enc.cur = cmd; s->enc.end = s->cmd + size;
    s->reply = calloc(1, reply + TEMP_SIZE + 1);
    return &s->enc;
}
void npt_ring_submit_command(struct npt_ring *r, struct npt_ring_submit_command *s)
{
    if (s->enc.fatal || s->enc.cur != s->enc.end) { printf("  encoder size mismatch\n"); refused = true; }
    r->commands++; r->bytes += s->size;
    s->got = host_execute(s->cmd, s->size, s->reply, s->reply_size);
    if (s->got < 0) refused = true;
    if (!s->reply_size) free(s->reply);
}
struct npt_cs_decoder *npt_ring_get_command_reply(struct npt_ring *r, struct npt_ring_submit_command *s)
{
    (void)r;
    if (s->got < 0) return NULL;
    s->dec = (struct npt_cs_decoder){ .cur = s->reply, .end = s->reply + s->got, .temp = s->reply + s->reply_size };
    return &s->dec;
}
void npt_ring_free_command_reply(struct npt_ring *r, struct npt_ring_submit_command *s) { (void)r; free(s->reply); }

typedef HRESULT (WINAPI *Compile)(const void *, SIZE_T, const char *, const void *, void *, const char *, const char *, UINT, UINT, void **, void **);
static const char hlsl[] =
    "float4 vs(uint i : SV_VertexID) : SV_Position { return float4(i == 2 ? 3 : -1, i == 1 ? 3 : -1, 0, 1); }\n"
    "float4 back(uint i : SV_VertexID) : SV_Position { return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0, 1); }\n"
    "float4 ps(float4 p : SV_Position) : SV_Target { if (p.x > 128) discard; return p.y < 128 ? float4(1,0,0,1) : float4(0,1,0,1); }\n";

static void *blob_ptr(void *b) { return ((void *(WINAPI *)(void *))(*(void ***)b)[3])(b); }
static SIZE_T blob_len(void *b) { return ((SIZE_T(WINAPI *)(void *))(*(void ***)b)[4])(b); }

#define ID(p) npt_object_get_id(p)
#define CHECK(name, ok) do { bool _ok = (ok); printf("%s  %s\n", _ok ? "PASS" : "FAIL", name); failed += !_ok; } while (0)

static bool d3d11(struct npt_ring *r)
{
    int failed = 0;
    D3D_FEATURE_LEVEL want = D3D_FEATURE_LEVEL_11_1, got = 0;
    ID3D11Device *dev = NULL; ID3D11DeviceContext *ctx = NULL;
    HRESULT hr = npt_call_D3D11CreateDevice(r, NULL, D3D_DRIVER_TYPE_HARDWARE, 0, 0, &want, 1, 7, &dev, &got, &ctx);
    CHECK("D3D11CreateDevice on the GPU, feature level 11_1", hr == 0 && got == D3D_FEATURE_LEVEL_11_1);
    if (hr) return false;

    D3D11_TEXTURE2D_DESC d = { .Width = 256, .Height = 256, .MipLevels = 1, .ArraySize = 1, .Format = DXGI_FORMAT_B8G8R8A8_UNORM,
                               .SampleDesc = { 1, 0 }, .Usage = D3D11_USAGE_DEFAULT, .BindFlags = D3D11_BIND_RENDER_TARGET };
    ID3D11Texture2D *rt = NULL, *staging = NULL; ID3D11RenderTargetView *rtv = NULL;
    CHECK("CreateTexture2D, render target", npt_call_ID3D11Device_CreateTexture2D(r, ID(dev), &d, NULL, &rt) == 0);
    d.Usage = D3D11_USAGE_STAGING; d.BindFlags = 0; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    CHECK("CreateTexture2D, staging", npt_call_ID3D11Device_CreateTexture2D(r, ID(dev), &d, NULL, &staging) == 0);
    CHECK("CreateRenderTargetView", npt_call_ID3D11Device_CreateRenderTargetView(r, ID(dev), (ID3D11Resource *)rt, NULL, &rtv) == 0);

    Compile compile = (Compile)GetProcAddress(LoadLibraryA("d3dcompiler_47.dll"), "D3DCompile");
    void *vb = NULL, *bb = NULL, *pb = NULL; ID3D11VertexShader *vs = NULL, *back = NULL; ID3D11PixelShader *ps = NULL;
    compile(hlsl, sizeof hlsl - 1, NULL, NULL, NULL, "vs", "vs_5_0", 0, 0, &vb, NULL);
    compile(hlsl, sizeof hlsl - 1, NULL, NULL, NULL, "back", "vs_5_0", 0, 0, &bb, NULL);
    compile(hlsl, sizeof hlsl - 1, NULL, NULL, NULL, "ps", "ps_5_0", 0, 0, &pb, NULL);
    CHECK("CreateVertexShader from DXBC", npt_call_ID3D11Device_CreateVertexShader(r, ID(dev), blob_ptr(vb), blob_len(vb), NULL, &vs) == 0
          && npt_call_ID3D11Device_CreateVertexShader(r, ID(dev), blob_ptr(bb), blob_len(bb), NULL, &back) == 0);
    CHECK("CreatePixelShader from DXBC", npt_call_ID3D11Device_CreatePixelShader(r, ID(dev), blob_ptr(pb), blob_len(pb), NULL, &ps) == 0);

    const FLOAT blue[4] = { 0, 0, 1, 1 };
    D3D11_VIEWPORT vp = { 0, 0, 256, 256, 0, 1 };
    npt_async_ID3D11DeviceContext_ClearRenderTargetView(r, ID(ctx), rtv, blue);
    npt_async_ID3D11DeviceContext_OMSetRenderTargets(r, ID(ctx), 1, &rtv, NULL);
    npt_async_ID3D11DeviceContext_RSSetViewports(r, ID(ctx), 1, &vp);
    npt_async_ID3D11DeviceContext_IASetPrimitiveTopology(r, ID(ctx), 4 /* triangle list */);
    npt_async_ID3D11DeviceContext_PSSetShader(r, ID(ctx), ps, NULL, 0);
    uint32_t px[4] = { 0 };
    npt_async_ID3D11DeviceContext_VSSetShader(r, ID(ctx), back, NULL, 0);
    npt_async_ID3D11DeviceContext_Draw(r, ID(ctx), 3, 0);
    npt_async_ID3D11DeviceContext_CopyResource(r, ID(ctx), (ID3D11Resource *)staging, (ID3D11Resource *)rt);
    bool read = host_read_pixels(ID(ctx), ID(staging), 256, 256, px);
    CHECK("clear to blue; a triangle facing away is culled", read && px[0] == 0xFF0000FF && px[1] == px[0] && px[2] == px[0] && px[3] == px[0]);
    npt_async_ID3D11DeviceContext_VSSetShader(r, ID(ctx), vs, NULL, 0);
    npt_async_ID3D11DeviceContext_Draw(r, ID(ctx), 3, 0);
    npt_async_ID3D11DeviceContext_CopyResource(r, ID(ctx), (ID3D11Resource *)staging, (ID3D11Resource *)rt);
    read = host_read_pixels(ID(ctx), ID(staging), 256, 256, px);
    printf("      quadrants: %08x %08x %08x %08x\n", px[0], px[1], px[2], px[3]);
    CHECK("shaded triangle: red, green, and blue where discarded",
          read && px[0] == 0xFFFF0000 && px[2] == 0xFF00FF00 && px[1] == 0xFF0000FF && px[3] == 0xFF0000FF);
    CHECK("no command refused", !refused);

    /* A guest may send anything: every truncation of a command must be refused without a crash. */
    d.Usage = D3D11_USAGE_DEFAULT; d.CPUAccessFlags = 0; d.BindFlags = D3D11_BIND_RENDER_TARGET;
    uint8_t cmd[256], reply[256];
    size_t size = npt_sizeof_ID3D11Device_CreateTexture2D(&d, NULL, &rt);
    struct npt_cs_encoder enc = { .cur = cmd, .end = cmd + sizeof cmd };
    npt_encode_ID3D11Device_CreateTexture2D(&enc, NPT_CMD_FLAG_REPLY, ID(dev), &d, NULL, &rt);
    unsigned accepted = 0;
    npt_quiet = true;
    for (size_t n = 0; n < size; n++) {
        if (n >= sizeof(struct npt_command_header)) ((struct npt_command_header *)cmd)->cmd_size = (uint32_t)n;
        accepted += host_execute(cmd, n, reply, sizeof reply) >= 0;
    }
    ((struct npt_command_header *)cmd)->cmd_size = (uint32_t)size;
    ((struct npt_command_header *)cmd)->object_id = 200;
    accepted += host_execute(cmd, size, reply, sizeof reply) >= 0;
    npt_quiet = false;
    printf("%s  %u truncated commands and an unknown object refused (%u accepted)\n", accepted ? "FAIL" : "PASS", (unsigned)size, accepted);
    return !failed && !accepted;
}

static bool d3d12(struct npt_ring *r)
{
    int failed = 0;
    void *dev = NULL, *heap = NULL;
    refused = false;
    CHECK("D3D12CreateDevice, feature level 11_0", npt_call_D3D12CreateDevice(r, NULL, D3D_FEATURE_LEVEL_11_0, &NPT_IID_ID3D12Device, &dev) == 0);
    D3D12_DESCRIPTOR_HEAP_DESC hd = { .Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV, .NumDescriptors = 7 };
    CHECK("CreateDescriptorHeap", npt_call_ID3D12Device_CreateDescriptorHeap(r, ID(dev), &hd, &NPT_IID_ID3D12DescriptorHeap, &heap) == 0);
    /* Methods that return a structure: the call would corrupt memory if the calling convention were wrong. */
    D3D12_DESCRIPTOR_HEAP_DESC back = npt_call_ID3D12DescriptorHeap_GetDesc(r, ID(heap));
    D3D12_CPU_DESCRIPTOR_HANDLE h = npt_call_ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(r, ID(heap));
    CHECK("structure returns (GetDesc, heap start)", back.NumDescriptors == 7 && back.Type == hd.Type && h.ptr != 0);
    CHECK("no command refused", !refused);
    return !failed;
}

int main(void)
{
    struct npt_ring ring = { 0 };
    setvbuf(stdout, NULL, _IONBF, 0);
    printf("== Direct3D 12 through the wire\n");
    bool ok = d3d12(&ring);
    printf("== What replaces Linux dma-bufs on a Windows host\n");
    ok &= native_checks();
    printf("== Direct3D 11 through the wire\n");
    ok &= d3d11(&ring);
    printf("%u commands, %zu bytes. %s\n", ring.commands, ring.bytes, ok ? "ALL PASS" : "SOMETHING FAILED");
    return !ok;
}
