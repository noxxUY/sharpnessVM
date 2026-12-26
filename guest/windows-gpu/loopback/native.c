/* The Linux host shares memory with dma-bufs. These are the Windows calls that would take their place. */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d11_1.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <stdbool.h>
#include <stdio.h>

#define CHECK(name, ok) do { bool _ok = (ok); printf("%s  %s\n", _ok ? "PASS" : "FAIL", name); all &= _ok; } while (0)

/* A texture drawn by one device and read by another, as DWM does with every window. */
static bool shared_texture(void)
{
    ID3D11Device *a = NULL, *b = NULL; ID3D11DeviceContext *ca = NULL, *cb = NULL;
    ID3D11Device1 *b1 = NULL; ID3D11Texture2D *t = NULL, *o = NULL, *s = NULL; ID3D11RenderTargetView *v = NULL;
    IDXGIResource1 *r = NULL; IDXGIKeyedMutex *ka = NULL, *kb = NULL; HANDLE h = NULL;
    if (FAILED(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &a, NULL, &ca))) return false;
    if (FAILED(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &b, NULL, &cb))) return false;
    D3D11_TEXTURE2D_DESC d = { 64, 64, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, { 1, 0 }, D3D11_USAGE_DEFAULT,
        D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, 0, D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX };
    if (FAILED(ID3D11Device_CreateTexture2D(a, &d, NULL, &t))) return false;
    if (FAILED(ID3D11Texture2D_QueryInterface(t, &IID_IDXGIResource1, (void **)&r))) return false;
    if (FAILED(IDXGIResource1_CreateSharedHandle(r, NULL, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE, NULL, &h))) return false;
    ID3D11Texture2D_QueryInterface(t, &IID_IDXGIKeyedMutex, (void **)&ka);
    ID3D11Device_CreateRenderTargetView(a, (ID3D11Resource *)t, NULL, &v);
    const FLOAT orange[4] = { 1, 0.5f, 0, 1 };
    IDXGIKeyedMutex_AcquireSync(ka, 0, 1000);
    ID3D11DeviceContext_ClearRenderTargetView(ca, v, orange);
    IDXGIKeyedMutex_ReleaseSync(ka, 1);
    ID3D11Device_QueryInterface(b, &IID_ID3D11Device1, (void **)&b1);
    if (FAILED(ID3D11Device1_OpenSharedResource1(b1, h, &IID_ID3D11Texture2D, (void **)&o))) return false;
    d.Usage = D3D11_USAGE_STAGING; d.BindFlags = 0; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ; d.MiscFlags = 0;
    if (FAILED(ID3D11Device_CreateTexture2D(b, &d, NULL, &s))) return false;
    ID3D11Texture2D_QueryInterface(o, &IID_IDXGIKeyedMutex, (void **)&kb);
    if (IDXGIKeyedMutex_AcquireSync(kb, 1, 1000) != S_OK) return false;
    ID3D11DeviceContext_CopyResource(cb, (ID3D11Resource *)s, (ID3D11Resource *)o);
    IDXGIKeyedMutex_ReleaseSync(kb, 0);
    D3D11_MAPPED_SUBRESOURCE m;
    if (FAILED(ID3D11DeviceContext_Map(cb, (ID3D11Resource *)s, 0, D3D11_MAP_READ, 0, &m))) return false;
    DWORD px = *(DWORD *)m.pData;
    printf("      pixel seen by the second device: %08lx\n", px);
    return px == 0xFFFF8000 || px == 0xFFFF7F00;
}

/* A GPU heap over ordinary memory, the kind the VM would see through the shared-memory BAR. */
static bool heap_over_section(void)
{
    enum { SIZE = 1 << 20 };
    ID3D12Device *d = NULL; ID3D12Device3 *d3 = NULL; ID3D12Heap *heap = NULL; ID3D12Resource *src = NULL, *dst = NULL;
    ID3D12CommandQueue *q = NULL; ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL; ID3D12Fence *f = NULL;
    HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE | SEC_COMMIT, 0, SIZE, NULL);
    DWORD *p = MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, SIZE);
    if (!p || FAILED(D3D12CreateDevice(NULL, D3D_FEATURE_LEVEL_11_0, &IID_ID3D12Device, (void **)&d))) return false;
    if (FAILED(ID3D12Device_QueryInterface(d, &IID_ID3D12Device3, (void **)&d3))) return false;
    HRESULT hr = ID3D12Device3_OpenExistingHeapFromFileMapping(d3, section, &IID_ID3D12Heap, (void **)&heap);
    if (FAILED(hr)) { printf("      OpenExistingHeapFromFileMapping: %08lx\n", hr); return false; }
    D3D12_RESOURCE_DESC rd = { .Dimension = D3D12_RESOURCE_DIMENSION_BUFFER, .Width = SIZE, .Height = 1, .DepthOrArraySize = 1, .MipLevels = 1,
        .SampleDesc = { 1, 0 }, .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR, .Flags = D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER };
    if (FAILED(ID3D12Device_CreatePlacedResource(d, heap, 0, &rd, D3D12_RESOURCE_STATE_COPY_SOURCE, NULL, &IID_ID3D12Resource, (void **)&src))) return false;
    rd.Flags = 0;
    D3D12_HEAP_PROPERTIES hp = { .Type = D3D12_HEAP_TYPE_READBACK };
    if (FAILED(ID3D12Device_CreateCommittedResource(d, &hp, 0, &rd, D3D12_RESOURCE_STATE_COPY_DEST, NULL, &IID_ID3D12Resource, (void **)&dst))) return false;
    for (DWORD i = 0; i < SIZE / 4; i++) p[i] = i * 2654435761u; /* written by the CPU after the heap exists */
    D3D12_COMMAND_QUEUE_DESC qd = { .Type = D3D12_COMMAND_LIST_TYPE_DIRECT };
    ID3D12Device_CreateCommandQueue(d, &qd, &IID_ID3D12CommandQueue, (void **)&q);
    ID3D12Device_CreateCommandAllocator(d, qd.Type, &IID_ID3D12CommandAllocator, (void **)&al);
    ID3D12Device_CreateCommandList(d, 0, qd.Type, al, NULL, &IID_ID3D12GraphicsCommandList, (void **)&cl);
    ID3D12GraphicsCommandList_CopyBufferRegion(cl, dst, 0, src, 0, SIZE);
    ID3D12GraphicsCommandList_Close(cl);
    ID3D12CommandQueue_ExecuteCommandLists(q, 1, (ID3D12CommandList **)&cl);
    ID3D12Device_CreateFence(d, 0, 0, &IID_ID3D12Fence, (void **)&f);
    HANDLE e = CreateEventW(NULL, FALSE, FALSE, NULL);
    ID3D12CommandQueue_Signal(q, f, 1);
    ID3D12Fence_SetEventOnCompletion(f, 1, e);
    if (WaitForSingleObject(e, 5000) != WAIT_OBJECT_0) return false;
    DWORD *got = NULL;
    if (FAILED(ID3D12Resource_Map(dst, 0, NULL, (void **)&got))) return false;
    return memcmp(got, p, SIZE) == 0;
}

bool native_checks(void)
{
    bool all = true;
    CHECK("D3D11 texture shared between two devices by NT handle", shared_texture());
    CHECK("D3D12 GPU reads a heap over a memory section, 1 MiB", heap_over_section());
    return all;
}
