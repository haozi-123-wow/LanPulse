// Windows 系统共享（Share Target）Win32 入口辅助。
//
// 在 Flutter runner 的 wWinMain 里、创建主窗口之前调用
// `LanPulse::CollectShareTargetFiles()`：若本次进程由系统共享面板激活，
// 会把 IStorageItem 流式落盘到 %LOCALAPPDATA%\LanPulse\share_inbox\<uuid>\，
// 返回本地路径列表；随后把这些路径写入 pending-share.json，
// Dart 启动时读取并带入发送页（见下方 README 的集成片段）。
#include <windows.h>
#include <shlobj.h>
#include <winrt/Windows.ApplicationModel.Activation.h>
#include <winrt/Windows.ApplicationModel.DataTransfer.h>
#include <winrt/Windows.Storage.h>
#include <winrt/Windows.Storage.Streams.h>
#include <winrt/Windows.Foundation.h>
#include <filesystem>
#include <fstream>
#include <string>
#include <vector>

namespace LanPulse {

namespace fs = std::filesystem;
using namespace winrt;
using namespace winrt::Windows::ApplicationModel::Activation;
using namespace winrt::Windows::ApplicationModel::DataTransfer;
using namespace winrt::Windows::Storage;

static std::wstring InboxRoot() {
  PWSTR local = nullptr;
  SHGetKnownFolderPath(FOLDERID_LocalAppData, 0, nullptr, &local);
  std::wstring path(local ? local : L".");
  CoTaskMemFree(local);
  path += L"\\LanPulse\\share_inbox";
  fs::create_directories(path);
  return path;
}

// 返回已落盘的本地文件路径；若当前不是共享激活则返回空。
std::vector<std::wstring> CollectShareTargetFiles() {
  std::vector<std::wstring> paths;
  try {
    init_apartment(apartment_type::single_threaded);
    auto args = AppInstance::GetActivatedEventArgs();
    if (args.Kind() != ActivationKind::ShareTarget) return paths;
    auto share = args.Data().As<ShareTargetActivatedEventArgs>().ShareOperation();
    auto items = share.Data().GetStorageItemsAsync().get();
    const auto root = InboxRoot();
    const auto batch = fs::path(root) / std::to_wstring(GetTickCount64());
    fs::create_directories(batch);
    for (auto const& item : items) {
      try {
        auto file = item.As<StorageFile>();
        if (!file) continue;
        // 虚拟文件没有磁盘路径：复制到 inbox，交由 Rust cleanup_source 清理。
        fs::path target = batch / std::wstring(file.Name());
        file.CopyAsync(StorageFolder::GetFolderFromPathAsync(batch.wstring()).get(),
                       file.Name(), NameCollisionOption::ReplaceExisting)
            .get();
        paths.push_back(target.wstring());
      } catch (...) {
        // 单个文件失败不影响其余文件。
      }
    }
    share.ReportCompleted();
  } catch (...) {
    // 非共享激活或 WinRT 不可用：静默返回空列表。
  }
  return paths;
}

// 把路径列表写入 pending-share.json，供 Dart 启动时消费。
void WritePendingShare(const std::vector<std::wstring>& paths) {
  if (paths.empty()) return;
  std::ofstream out(fs::path(InboxRoot()) / "pending-share.json",
                    std::ios::binary | std::ios::trunc);
  out << "[";
  for (size_t i = 0; i < paths.size(); ++i) {
    if (i) out << ",";
    out << "\"";
    for (wchar_t ch : paths[i]) {
      if (ch == L'\\' || ch == L'"') out << '\\';
      out << static_cast<char>(ch);  // 仅用于 ASCII 路径；生产环境请用 WideCharToMultiByte。
    }
    out << "\"";
  }
  out << "]";
}

}  // namespace LanPulse
