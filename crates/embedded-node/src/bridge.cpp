#include <node.h>
#include <uv.h>
#include <v8.h>

#ifdef _WIN32
#include "libnode_exports.inc"
#endif

#include <atomic>
#include <cstdint>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <string_view>
#include <vector>

namespace {

using EmitFn = void (*)(void* user_data, uint32_t client_id, const char* utf8, size_t len);
using ReadFn = int (*)(void* user_data, const char* path_utf8, size_t path_len,
                       const char* digest_utf8, size_t digest_len,
                       int base64,
                       char** out_ptr, size_t* out_len);
using FreeBufFn = void (*)(char* ptr, size_t len);
using LogFn = void (*)(void* user_data, const char* utf8, size_t len);
using DispatchReadyFn = void (*)(void* user_data);

struct HostCallbacks {
  void* user_data = nullptr;
  EmitFn emit = nullptr;
  ReadFn read = nullptr;
  FreeBufFn free_buf = nullptr;
  LogFn log = nullptr;
};

std::mutex g_init_mutex;
std::shared_ptr<node::InitializationResult> g_init_result;
node::MultiIsolatePlatform* g_platform = nullptr;

std::string ToStdString(v8::Isolate* isolate, v8::Local<v8::Value> value) {
  v8::String::Utf8Value utf8(isolate, value);
  if (*utf8 == nullptr) return {};
  return std::string(*utf8, utf8.length());
}

void ThrowJsError(v8::Isolate* isolate, const std::string& message) {
  isolate->ThrowException(v8::Exception::Error(
      v8::String::NewFromUtf8(isolate, message.c_str(), v8::NewStringType::kNormal,
                              static_cast<int>(message.size()))
          .ToLocalChecked()));
}

void HostEmitCallback(const v8::FunctionCallbackInfo<v8::Value>& args) {
  v8::Isolate* isolate = args.GetIsolate();
  auto* cb = static_cast<HostCallbacks*>(args.Data().As<v8::External>()->Value());
  if (!cb || !cb->emit || args.Length() < 2) return;
  uint32_t client_id = args[0]->Uint32Value(isolate->GetCurrentContext()).FromMaybe(0);
  v8::String::Utf8Value text(isolate, args[1]);
  if (*text != nullptr) {
    cb->emit(cb->user_data, client_id, *text, static_cast<size_t>(text.length()));
  }
}

void HostLogCallback(const v8::FunctionCallbackInfo<v8::Value>& args) {
  v8::Isolate* isolate = args.GetIsolate();
  auto* cb = static_cast<HostCallbacks*>(args.Data().As<v8::External>()->Value());
  if (!cb || !cb->log || args.Length() < 1) return;
  v8::String::Utf8Value text(isolate, args[0]);
  if (*text != nullptr) {
    cb->log(cb->user_data, *text, static_cast<size_t>(text.length()));
  }
}

void HostReadImpl(const v8::FunctionCallbackInfo<v8::Value>& args, int base64) {
  v8::Isolate* isolate = args.GetIsolate();
  auto* cb = static_cast<HostCallbacks*>(args.Data().As<v8::External>()->Value());
  if (!cb || !cb->read || !cb->free_buf || args.Length() < 1) {
    ThrowJsError(isolate, "dshrRead unavailable");
    return;
  }
  v8::String::Utf8Value path(isolate, args[0]);
  v8::String::Utf8Value digest(
      isolate, args.Length() >= 2 && args[1]->IsString()
                   ? args[1]
                   : v8::String::Empty(isolate).As<v8::Value>());
  char* out_ptr = nullptr;
  size_t out_len = 0;
  int status = cb->read(
      cb->user_data,
      *path ? *path : "", static_cast<size_t>(path.length()),
      *digest ? *digest : "", static_cast<size_t>(digest.length()),
      base64,
      &out_ptr, &out_len);
  std::string result;
  if (out_ptr != nullptr && out_len > 0) {
    result.assign(out_ptr, out_len);
  }
  if (out_ptr != nullptr) {
    cb->free_buf(out_ptr, out_len);
  }
  if (status != 0) {
    ThrowJsError(isolate, result.empty() ? "ASAR read failed" : result);
    return;
  }
  args.GetReturnValue().Set(
      v8::String::NewFromUtf8(isolate, result.data(), v8::NewStringType::kNormal,
                              static_cast<int>(result.size()))
          .ToLocalChecked());
}

void HostReadCallback(const v8::FunctionCallbackInfo<v8::Value>& args) {
  HostReadImpl(args, 0);
}

void HostAssetCallback(const v8::FunctionCallbackInfo<v8::Value>& args) {
  HostReadImpl(args, 1);
}

void InstallHostBinding(
    v8::Isolate* isolate,
    v8::Local<v8::Context> context,
    v8::Local<v8::Object> global,
    const char* name,
    v8::FunctionCallback callback,
    v8::Local<v8::External> data) {
  v8::Local<v8::Function> fn =
      v8::Function::New(context, callback, data).ToLocalChecked();
  global
      ->Set(context,
            v8::String::NewFromUtf8(isolate, name).ToLocalChecked(),
            fn)
      .Check();
}

struct PendingMessage {
  uint32_t kind = 0;  // 0 = message, 1 = eval, 2 = shutdown
  uint32_t client_id = 0;
  std::string payload;
};

struct RuntimeInstance {
  HostCallbacks callbacks;
  std::mutex queue_mutex;
  std::vector<PendingMessage> queue;
  std::atomic<bool> shutting_down{false};
  uv_async_t async{};
  std::atomic<bool> async_initialized{false};
  uv_loop_t* loop = nullptr;
  v8::Isolate* isolate = nullptr;
  node::Environment* env = nullptr;
  v8::Global<v8::Context> context;
  v8::Global<v8::Function> dispatch_fn;
};

void DrainQueueOnUvThread(RuntimeInstance* inst) {
  std::vector<PendingMessage> batch;
  {
    std::lock_guard<std::mutex> lock(inst->queue_mutex);
    batch.swap(inst->queue);
  }
  if (batch.empty() || !inst->isolate || !inst->env) return;

  v8::Isolate* isolate = inst->isolate;
  v8::Locker locker(isolate);
  v8::Isolate::Scope isolate_scope(isolate);
  v8::HandleScope handle_scope(isolate);
  v8::Local<v8::Context> context = inst->context.Get(isolate);
  v8::Context::Scope context_scope(context);

  bool request_stop = false;
  {
    v8::MicrotasksScope microtasks(context,
                                   v8::MicrotasksScope::kDoNotRunMicrotasks);
    for (const auto& msg : batch) {
      if (msg.kind == 2) {
        request_stop = true;
        continue;
      }
      if (msg.kind == 1) {
        v8::TryCatch try_catch(isolate);
        v8::Local<v8::String> source =
            v8::String::NewFromUtf8(isolate, msg.payload.data(),
                                    v8::NewStringType::kNormal,
                                    static_cast<int>(msg.payload.size()))
                .ToLocalChecked();
        v8::MaybeLocal<v8::Script> script = v8::Script::Compile(context, source);
        if (!script.IsEmpty()) {
          v8::MaybeLocal<v8::Value> res = script.ToLocalChecked()->Run(context);
          (void)res;
        }
        if (try_catch.HasCaught()) {
          std::string err = ToStdString(isolate, try_catch.Exception());
          if (inst->callbacks.log) {
            inst->callbacks.log(inst->callbacks.user_data, err.data(), err.size());
          }
        }
        continue;
      }
      if (msg.kind == 0 && !inst->dispatch_fn.IsEmpty()) {
        v8::TryCatch try_catch(isolate);
        v8::Local<v8::Function> fn = inst->dispatch_fn.Get(isolate);
        v8::Local<v8::Value> argv[2] = {
            v8::Integer::NewFromUnsigned(isolate, msg.client_id),
            v8::String::NewFromUtf8(isolate, msg.payload.data(),
                                    v8::NewStringType::kNormal,
                                    static_cast<int>(msg.payload.size()))
                .ToLocalChecked(),
        };
        v8::MaybeLocal<v8::Value> res =
            fn->Call(context, context->Global(), 2, argv);
        (void)res;
        if (try_catch.HasCaught()) {
          std::string err = ToStdString(isolate, try_catch.Exception());
          if (inst->callbacks.log) {
            inst->callbacks.log(inst->callbacks.user_data, err.data(), err.size());
          }
        }
      }
    }
  }
  isolate->PerformMicrotaskCheckpoint();

  if (request_stop) {
    inst->shutting_down.store(true);
    if (inst->async_initialized.exchange(false)) {
      uv_close(reinterpret_cast<uv_handle_t*>(&inst->async), nullptr);
    }
    uv_stop(inst->loop);
  }
}

void OnAsyncWake(uv_async_t* handle) {
  auto* inst = static_cast<RuntimeInstance*>(handle->data);
  if (!inst) return;
  DrainQueueOnUvThread(inst);
}

void SetError(char** out_error, size_t* out_error_len, const std::string& msg) {
  if (!out_error || !out_error_len) return;
  char* buf = new char[msg.size()];
  std::memcpy(buf, msg.data(), msg.size());
  *out_error = buf;
  *out_error_len = msg.size();
}

}  // namespace

extern "C" {

void dshr_node_free_string(char* ptr, size_t len) {
  (void)len;
  delete[] ptr;
}

int dshr_node_init(char** out_error, size_t* out_error_len) {
  std::lock_guard<std::mutex> lock(g_init_mutex);
  if (g_init_result) return 0;

  std::vector<std::string> args = {"dshr-embedded-node"};
  auto flags = static_cast<node::ProcessInitializationFlags::Flags>(
      node::ProcessInitializationFlags::kNoDefaultSignalHandling |
      node::ProcessInitializationFlags::kDisableNodeOptionsEnv |
      node::ProcessInitializationFlags::kNoParseGlobalDebugVariables |
      node::ProcessInitializationFlags::kNoPrintHelpOrVersionOutput |
      node::ProcessInitializationFlags::kNoAdjustResourceLimits);
  g_init_result = node::InitializeOncePerProcess(args, flags);
  if (!g_init_result || !g_init_result->errors().empty()) {
    std::string combined;
    if (g_init_result) {
      for (const auto& err : g_init_result->errors()) {
        if (!combined.empty()) combined += "\n";
        combined += err;
      }
    } else {
      combined = "InitializeOncePerProcess returned null";
    }
    SetError(out_error, out_error_len, combined);
    return 1;
  }
  if (g_init_result->early_return()) {
    SetError(out_error, out_error_len, "InitializeOncePerProcess requested early return");
    return g_init_result->exit_code() == 0 ? 1 : g_init_result->exit_code();
  }
  g_platform = g_init_result->platform();
  if (!g_platform) {
    SetError(out_error, out_error_len, "Node MultiIsolatePlatform is null");
    return 2;
  }
  return 0;
}

void* dshr_node_create_handle(
    void* user_data,
    EmitFn emit,
    ReadFn read,
    FreeBufFn free_buf,
    LogFn log) {
  auto* inst = new RuntimeInstance();
  inst->callbacks = HostCallbacks{user_data, emit, read, free_buf, log};
  return inst;
}

void dshr_node_destroy_handle(void* handle) {
  auto* inst = static_cast<RuntimeInstance*>(handle);
  delete inst;
}

int dshr_node_post_message(
    void* handle,
    uint32_t kind,
    uint32_t client_id,
    const char* utf8,
    size_t len) {
  auto* inst = static_cast<RuntimeInstance*>(handle);
  if (!inst || inst->shutting_down.load()) return 1;
  {
    std::lock_guard<std::mutex> lock(inst->queue_mutex);
    PendingMessage msg;
    msg.kind = kind;
    msg.client_id = client_id;
    if (utf8 && len > 0) msg.payload.assign(utf8, len);
    inst->queue.push_back(std::move(msg));
  }
  if (inst->async_initialized.load()) {
    uv_async_send(&inst->async);
  }
  return 0;
}

int dshr_node_run_loop(
    void* handle,
    const char* bootstrap_utf8,
    size_t bootstrap_len,
    DispatchReadyFn on_ready,
    void* on_ready_data,
    char** out_error,
    size_t* out_error_len) {
  auto* inst = static_cast<RuntimeInstance*>(handle);
  if (!inst) {
    SetError(out_error, out_error_len, "null handle");
    return 1;
  }
  if (!g_platform) {
    int rc = dshr_node_init(out_error, out_error_len);
    if (rc != 0) return rc;
  }

  std::vector<std::string> args = {"dshr-embedded-node"};
  std::vector<std::string> errors;
  auto env_flags = static_cast<node::EnvironmentFlags::Flags>(
      node::EnvironmentFlags::kNoCreateInspector |
      node::EnvironmentFlags::kNoStartDebugSignalHandler |
      node::EnvironmentFlags::kNoNativeAddons |
      node::EnvironmentFlags::kNoGlobalSearchPaths |
      node::EnvironmentFlags::kHideConsoleWindows);
  std::unique_ptr<node::CommonEnvironmentSetup> setup =
      node::CommonEnvironmentSetup::Create(
          g_platform,
          &errors,
          args,
          std::vector<std::string>{},
          env_flags);
  if (!setup) {
    std::string combined;
    for (const auto& err : errors) {
      if (!combined.empty()) combined += "\n";
      combined += err;
    }
    SetError(out_error, out_error_len, combined.empty() ? "CommonEnvironmentSetup::Create failed" : combined);
    return 2;
  }

  v8::Isolate* isolate = setup->isolate();
  node::Environment* env = setup->env();
  uv_loop_t* loop = setup->event_loop();
  inst->isolate = isolate;
  inst->env = env;
  inst->loop = loop;

  int exit_code = 0;
  {
    v8::Locker locker(isolate);
    v8::Isolate::Scope isolate_scope(isolate);
    v8::HandleScope handle_scope(isolate);
    v8::Local<v8::Context> context = setup->context();
    v8::Context::Scope context_scope(context);
    inst->context.Reset(isolate, context);

    v8::Local<v8::Object> global = context->Global();
    v8::Local<v8::External> ext = v8::External::New(isolate, &inst->callbacks);
    InstallHostBinding(isolate, context, global, "__dshrNativeEmit", HostEmitCallback, ext);
    InstallHostBinding(isolate, context, global, "__dshrNativeRead", HostReadCallback, ext);
    InstallHostBinding(isolate, context, global, "__dshrNativeAsset", HostAssetCallback, ext);
    InstallHostBinding(isolate, context, global, "__dshrNativeLog", HostLogCallback, ext);

    inst->async.data = inst;
    int async_rc = uv_async_init(loop, &inst->async, OnAsyncWake);
    if (async_rc != 0) {
      inst->context.Reset();
      inst->env = nullptr;
      inst->isolate = nullptr;
      inst->loop = nullptr;
      SetError(out_error, out_error_len, "uv_async_init failed");
      return async_rc;
    }
    inst->async_initialized.store(true);

    std::string bootstrap(bootstrap_utf8 ? bootstrap_utf8 : "", bootstrap_len);
    v8::MaybeLocal<v8::Value> loadenv_ret = node::LoadEnvironment(
        env,
        std::string_view(bootstrap.data(), bootstrap.size()));

    if (loadenv_ret.IsEmpty()) {
      SetError(out_error, out_error_len, "LoadEnvironment failed");
      exit_code = 3;
    } else {
      v8::Local<v8::Value> maybe_dispatch;
      if (global
              ->Get(context,
                    v8::String::NewFromUtf8(isolate, "__dshrDispatch")
                        .ToLocalChecked())
              .ToLocal(&maybe_dispatch) &&
          maybe_dispatch->IsFunction()) {
        inst->dispatch_fn.Reset(isolate, maybe_dispatch.As<v8::Function>());
      }
      // Drain anything queued before the loop starts.
      DrainQueueOnUvThread(inst);
      if (on_ready) on_ready(on_ready_data);

      v8::Maybe<int> spin = node::SpinEventLoop(env);
      exit_code = inst->shutting_down.load() ? 0 : spin.FromMaybe(1);
    }

    if (inst->async_initialized.exchange(false)) {
      uv_close(reinterpret_cast<uv_handle_t*>(&inst->async), nullptr);
      uv_run(loop, UV_RUN_NOWAIT);
    }
    inst->dispatch_fn.Reset();
    inst->context.Reset();
    inst->env = nullptr;
    inst->isolate = nullptr;
    inst->loop = nullptr;
  }

  // setup destructor cleans up Environment, IsolateData, Isolate on this thread.
  setup.reset();
  return exit_code;
}

int dshr_node_run_worker(int argc, char** argv) {
  return node::Start(argc, argv);
}

}  // extern "C"
