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
    wchar_t path[MAX_PATH];
    GetModuleFileNameW(nullptr, path, MAX_PATH);
    return SHStrDupW(path, icon);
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
    // 通过 Named Pipe 转交给已运行主进程；失败则由主程序冷启动接管。
    HANDLE pipe = CreateFileW(L"\\\\.\\pipe\\LanPulseSingleInstance",
                              GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr);
    if (pipe != INVALID_HANDLE_VALUE) {
      std::string message;
      for (const auto& path : paths) {
        char utf8[MAX_PATH * 4] = {0};
        WideCharToMultiByte(CP_UTF8, 0, path.c_str(), -1, utf8, sizeof(utf8), nullptr, nullptr);
        if (!message.empty()) message += "\n";
        message += utf8;
      }
      DWORD written = 0;
      WriteFile(pipe, message.data(), static_cast<DWORD>(message.size()), &written, nullptr);
      CloseHandle(pipe);
    } else {
      std::wstring command = L"lanpulse.exe --send";
      for (const auto& path : paths) command += L" \"" + path + L"\"";
      STARTUPINFOW si{sizeof(si)};
      PROCESS_INFORMATION pi{};
      CreateProcessW(nullptr, command.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &pi);
      if (pi.hProcess) CloseHandle(pi.hProcess);
      if (pi.hThread) CloseHandle(pi.hThread);
    }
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

STDAPI DllGetClassObject(REFCLSID clsid, REFIID riid, void** ppv) {
  if (clsid != CLSID_LanPulseSend) return CLASS_E_CLASSNOTAVAILABLE;
  auto* factory = new (std::nothrow) ClassFactory();
  if (!factory) return E_OUTOFMEMORY;
  const HRESULT hr = factory->QueryInterface(riid, ppv);
  factory->Release();
  return hr;
}

STDAPI DllCanUnloadNow() { return S_FALSE; }
