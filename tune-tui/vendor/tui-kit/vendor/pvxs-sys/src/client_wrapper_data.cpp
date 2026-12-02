// SPDX-License-Identifier: MPL-2.0
// client_wrapper_data.cpp - any Value as rows; info; get with a pvRequest;
// a context that asks one name server (tui-kit).
#include "data_rows.h"
#include <pvxs/client.h>

namespace pvxs_wrapper {
namespace rows {

namespace {
template <typename T, typename R>
void copy_array(const pvxs::Value &v, rust::Vec<R> &dst) {
    auto a = v.as<pvxs::shared_array<const T>>();
    dst.reserve(a.size());
    for (auto &x : a) dst.push_back(R(x));
}

void copy_text_array(const pvxs::Value &v, rust::Vec<rust::String> &dst) {
    auto a = v.as<pvxs::shared_array<const std::string>>();
    dst.reserve(a.size());
    for (auto &x : a) dst.push_back(text(x));
}
} // namespace

void walk(const pvxs::Value &v, const std::string &name, uint32_t depth,
          rust::Vec<FieldRow> &out, bool type_only, bool marked_only) {
    FieldRow r{};
    r.depth = depth;
    r.name = text(name);
    if (!v.valid()) {
        r.kind = K_NULL;
        out.push_back(std::move(r));
        return;
    }
    auto t = v.type();
    r.kind = kind_of(t);
    r.type_name = text(name_of(t));
    if (t.kind() == pvxs::Kind::Compound) {
        try {
            if (t.code == pvxs::TypeCode::StructA || t.code == pvxs::TypeCode::UnionA) {
                // the ID belongs to the element type
                pvxs::Value tmp(v);
                r.id = text(tmp.allocMember().id());
            } else if (t.code != pvxs::TypeCode::AnyA) {
                r.id = text(v.id());
            }
        } catch (...) {
        }
    }
    switch (r.kind) {
    case K_BOOL: r.b = v.as<bool>(); break;
    case K_INT: r.i = v.as<int64_t>(); break;
    case K_UINT: r.u = v.as<uint64_t>(); break;
    case K_FLOAT: r.f = v.as<double>(); break;
    case K_STRING: r.s = text(v.as<std::string>()); break;
    case K_BOOL_A: copy_array<bool>(v, r.ab); break;
    case K_INT_A: copy_array<int64_t>(v, r.ai); break;
    case K_UINT_A: copy_array<uint64_t>(v, r.au); break;
    case K_FLOAT_A: copy_array<double>(v, r.af); break;
    case K_STRING_A: copy_text_array(v, r.as_); break;
    default: break;
    }
    out.push_back(std::move(r));

    switch (t.code) {
    case pvxs::TypeCode::Struct:
        for (auto fld : v.ichildren()) {
            if (marked_only && !fld.isMarked(true, true)) continue;
            walk(fld, v.nameOf(fld), depth + 1, out, type_only, marked_only);
        }
        break;
    case pvxs::TypeCode::Union:
        if (type_only) {
            for (auto fld : v.ichildren()) walk(fld, v.nameOf(fld), depth + 1, out, type_only);
        } else {
            pvxs::Value sel;
            try {
                sel = v.as<pvxs::Value>();
            } catch (...) {
            }
            if (sel.valid()) walk(sel, v.nameOf(sel), depth + 1, out, false);
        }
        break;
    case pvxs::TypeCode::Any: {
        pvxs::Value sel;
        try {
            sel = v.as<pvxs::Value>();
        } catch (...) {
        }
        if (sel.valid()) walk(sel, "", depth + 1, out, type_only);
        break;
    }
    case pvxs::TypeCode::StructA:
    case pvxs::TypeCode::UnionA:
    case pvxs::TypeCode::AnyA: {
        auto arr = v.as<pvxs::shared_array<const pvxs::Value>>();
        if (type_only && t.code != pvxs::TypeCode::AnyA) {
            pvxs::Value tmp(v);
            walk(tmp.allocMember(), "", depth + 1, out, true);
        } else {
            for (auto &e : arr) walk(e, "", depth + 1, out, type_only);
        }
        break;
    }
    default:
        break;
    }
}

} // namespace rows

rust::Vec<FieldRow> value_walk(const ValueWrapper &val) {
    rust::Vec<FieldRow> out;
    rows::walk(val.get(), "", 0, out, false);
    return out;
}

rust::Vec<FieldRow> context_info_walk(ContextWrapper &ctx, rust::Str pv_name, double timeout) {
    std::string name(pv_name);
    try {
        auto v = ctx.raw().info(name).exec()->wait(timeout);
        rust::Vec<FieldRow> out;
        rows::walk(v, "", 0, out, true);
        return out;
    } catch (const std::exception &e) {
        throw PvxsError(std::string("Error in info for '") + name + "': " + e.what());
    }
}

std::unique_ptr<ValueWrapper> context_get_request(ContextWrapper &ctx, rust::Str pv_name,
                                                  rust::Str request, double timeout) {
    std::string name(pv_name);
    std::string req(request);
    try {
        auto b = ctx.raw().get(name);
        if (!req.empty()) b.pvRequest(req);
        auto v = b.exec()->wait(timeout);
        return std::make_unique<ValueWrapper>(std::move(v));
    } catch (const std::exception &e) {
        throw PvxsError(std::string("Error in get for '") + name + "': " + e.what());
    }
}

rust::Vec<FieldRow> context_get_rows(ContextWrapper &ctx, rust::Str pv_name, rust::Str request,
                                     double timeout) {
    auto v = context_get_request(ctx, pv_name, request, timeout);
    rust::Vec<FieldRow> out;
    rows::walk(v->get(), "", 0, out, false, request.size() > 0);
    return out;
}

void context_put_sets(ContextWrapper &ctx, rust::Str pv_name, const rust::Vec<FieldSet> &sets,
                      rust::Str request, double timeout) {
    std::string name(pv_name);
    std::string req(request);
    try {
        auto b = ctx.raw().put(name);
        if (!req.empty()) b.pvRequest(req);
        b.build([&sets](pvxs::Value &&proto) {
            auto v = proto.cloneEmpty();
            rows::apply_sets(v, sets);
            return v;
        });
        b.exec()->wait(timeout);
    } catch (const std::exception &e) {
        throw PvxsError(std::string("Error in put for '") + name + "': " + e.what());
    }
}

rust::Vec<FieldRow> context_rpc_rows(ContextWrapper &ctx, rust::Str pv_name,
                                     const rust::Vec<FieldSet> &args, double timeout) {
    std::string name(pv_name);
    try {
        auto b = ctx.raw().rpc(name);
        for (auto &a : args) {
            std::string n(a.path);
            switch (a.kind) {
            case rows::K_BOOL: b.arg(n, a.b); break;
            case rows::K_INT: b.arg(n, int64_t(a.i)); break;
            case rows::K_UINT: b.arg(n, uint64_t(a.u)); break;
            case rows::K_FLOAT: b.arg(n, a.f); break;
            case rows::K_STRING: b.arg(n, std::string(a.s)); break;
            default: throw std::runtime_error("argument '" + n + "' must be one value, not " +
                                              "an array or a structure");
            }
        }
        auto v = b.exec()->wait(timeout);
        rust::Vec<FieldRow> out;
        rows::walk(v, "", 0, out, false);
        return out;
    } catch (const std::exception &e) {
        throw PvxsError(std::string("Error in rpc for '") + name + "': " + e.what());
    }
}

void monitor_set_request(MonitorWrapper &monitor, rust::Str request) {
    monitor.set_request(std::string(request));
}

std::unique_ptr<ContextWrapper> create_context_for(rust::Str name_server) {
    try {
        pvxs::client::Config c;
        c.nameServers.push_back(std::string(name_server));
        c.autoAddrList = false;
        c.addressList.clear();
        return std::make_unique<ContextWrapper>(c.build());
    } catch (const std::exception &e) {
        throw PvxsError(std::string("Error creating context for '") + std::string(name_server) +
                        "': " + e.what());
    }
}

} // namespace pvxs_wrapper
