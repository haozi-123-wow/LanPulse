// LanPulse Win11 现代右键菜单（IExplorerCommand）。
//
// 需要 Package Identity（MSIX/Sparse Package）才能被 Win11 一级菜单加载。
// 构建：cmake -B build -A x64 && cmake --build build --config Release
// 注意：本文件是 COM 壳骨架，CLSID 需与 AppxManifest.xml 中注册值保持一致。
#include <windows.h>
#include <shobjidl.h>
#include <shlwapi.h>
#include <string>
#include <vector>

#pragma comment(lib, "shlwapi.lib")

static const CLSID CLSID_LanPulseSend =
    {0x6f1c2a70, 0x9d31, 0x4c22, {0x9a, 0x8e, 0x51, 0x7b, 0x2f, 0x10, 0x44, 0x01}};
static const wchar_t* kTitle = L"通过 LanPulse 发送";
static HINSTANCE g_module = nullptr;

// COM DLL 由 explorer.exe 加载，必须用 DLL 自身模块句柄定位同目录的 lanpulse.exe；
// 用 GetModuleFileNameW(nullptr, ...) 拿到的是 explorer.exe。
static std::wstring LauncherPath() {
  wchar_t path[MAX_PATH] = {0};
  if (g_module == nullptr || GetModuleFileNameW(g_module, path, MAX_PATH) == 0) {
    return L"lanpulse.exe";
  }
  std::wstring exe(path);
  const size_t slash = exe.find_last_of(L"\\/");
  if (slash == std::wstring::npos) return L"lanpulse.exe";
  const std::wstring candidate = exe.substr(0, slash + 1) + L"lanpulse.exe";
  // 打包布局中 exe 未必与 COM DLL 同目录；不存在时退回 PATH 查找。
  return GetFileAttributesW(candidate.c_str()) == INVALID_FILE_ATTRIBUTES
             ? L"lanpulse.exe"
             : candidate;
}

class LanPulseSendCommand : public IExplorerCommand {
 public:
  // IUnknown
  IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
    if (riid == IID_IUnknown || riid == IID_IExplorerCommand) {
      *ppv = static_cast<IExplorerCommand*>(this);
      AddRef();
      return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
  }
  IFACEMETHODIMP_(ULONG) AddRef() override { return InterlockedIncrement(&ref_); }
  IFACEMETHODIMP_(ULONG) Release() override {
    const ULONG count = InterlockedDecrement(&ref_);
    if (count == 0) delete this;
    return count;
  }

  // IExplorerCommand
  IFACEMETHODIMP GetTitle(IShellItemArray*, LPWSTR* name) override {
    return SHStrDupW(kTitle, name);
  }
  IFACEMETHODIMP GetIcon(IShellItemArray*, LPWSTR* icon) override {
    return SHStrDupW(LauncherPath().c_str(), icon);
  }
  IFACEMETHODIMP GetToolTip(IShellItemArray*, LPWSTR* tip) override {
    return SHStrDupW(L"发送到同组的其他设备", tip);
  }
  IFACEMETHODIMP GetCanonicalName(GUID* guid) override {
    *guid = CLSID_LanPulseSend;
    return S_OK;
  }
  IFACEMETHODIMP GetState(IShellItemArray*, BOOL, EXPCMDSTATE* state) override {
    *state = ECS_ENABLED;
    return S_OK;
  }
  IFACEMETHODIMP GetFlags(EXPCMDFLAGS* flags) override {
    *flags = ECF_DEFAULT;
    return S_OK;
  }
  IFACEMETHODIMP EnumSubCommands(IEnumExplorerCommand** commands) override {
    *commands = nullptr;
    return E_NOTIMPL;
  }
  IFACEMETHODIMP Invoke(IShellItemArray* items, IBindCtx*) override {
    DWORD count = 0;
    if (FAILED(items->GetCount(&count))) return E_FAIL;
    std::vector<std::wstring> paths;
    for (DWORD i = 0; i < count; ++i) {
      IShellItem* item = nullptr;
      if (FAILED(items->GetItemAt(i, &item))) continue;
      LPWSTR path = nullptr;
      if (SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &path))) {
        paths.emplace_back(path);
        CoTaskMemFree(path);
      }
      item->Release();
    }
    if (paths.empty()) return S_FALSE;
    // 与 single_instance.dart 保持一致：直接启动同目录的 lanpulse.exe --send，
    // 由它通过 127.0.0.1 回环端口把路径转发给已运行的主进程。
    std::wstring command = L"\"" + LauncherPath() + L"\" --send";
    for (const auto& path : paths) command += L" \"" + path + L"\"";
    std::vector<wchar_t> cmd_buf(command.begin(), command.end());
    cmd_buf.push_back(L'\0');
    STARTUPINFOW si{sizeof(si)};
    PROCESS_INFORMATION pi{};
    if (!CreateProcessW(nullptr, cmd_buf.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &pi)) {
      return HRESULT_FROM_WIN32(GetLastError());
    }
    if (pi.hProcess) CloseHandle(pi.hProcess);
    if (pi.hThread) CloseHandle(pi.hThread);
    return S_OK;
  }

 private:
  ~LanPulseSendCommand() = default;
  LONG ref_ = 1;
};

class ClassFactory : public IClassFactory {
 public:
  IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
    if (riid == IID_IUnknown || riid == IID_IClassFactory) {
      *ppv = static_cast<IClassFactory*>(this);
      AddRef();
      return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
  }
  IFACEMETHODIMP_(ULONG) AddRef() override { return 2; }
  IFACEMETHODIMP_(ULONG) Release() override { return 1; }
  IFACEMETHODIMP CreateInstance(IUnknown* outer, REFIID riid, void** ppv) override {
    if (outer) return CLASS_E_NOAGGREGATION;
    auto* command = new (std::nothrow) LanPulseSendCommand();
    if (!command) return E_OUTOFMEMORY;
    const HRESULT hr = command->QueryInterface(riid, ppv);
    command->Release();
    return hr;
  }
  IFACEMETHODIMP LockServer(BOOL) override { return S_OK; }
};

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID) {
  if (reason == DLL_PROCESS_ATTACH) g_module = module;
  return TRUE;
}

STDAPI DllGetClassObject(REFCLSID clsid, REFIID riid, void** ppv) {
  if (clsid != CLSID_LanPulseSend) return CLASS_E_CLASSNOTAVAILABLE;
  auto* factory = new (std::nothrow) ClassFactory();
  if (!factory) return E_OUTOFMEMORY;
  const HRESULT hr = factory->QueryInterface(riid, ppv);
  factory->Release();
  return hr;
}

STDAPI DllCanUnloadNow() { return S_FALSE; }
