// SPDX-License-Identifier: MPL-2.0
// server_wrapper_data.cpp - build a pvxs::Value (type and data) from rows and
// open a SharedPV with it (tui-kit).
//
// A union's type is the members its rows list: rows from a value list only
// the selected member, so a union served this way has that one choice.
#include "data_rows.h"
#include <pvxs/sharedpv.h>
#include <cmath>
#include <cstdint>
#include <sstream>
#include <thread>

namespace pvxs_wrapper {
namespace rows {

size_t subtree_end(const rust::Vec<FieldRow> &rows, size_t i) {
    size_t j = i + 1;
    while (j < rows.size() && rows[j].depth > rows[i].depth) j++;
    return j;
}

std::vector<size_t> members(const rust::Vec<FieldRow> &rows, size_t i) {
    std::vector<size_t> out;
    size_t end = subtree_end(rows, i);
    for (size_t j = i + 1; j < end; j++)
        if (rows[j].depth == rows[i].depth + 1) out.push_back(j);
    return out;
}

// A structure/union array's element members: the first element's.
static std::vector<pvxs::Member> element_members(const rust::Vec<FieldRow> &rows, size_t i) {
    std::vector<pvxs::Member> kids;
    auto els = members(rows, i);
    if (!els.empty())
        for (auto k : members(rows, els[0])) kids.push_back(member_of(rows, k));
    return kids;
}

pvxs::Member member_of(const rust::Vec<FieldRow> &rows, size_t i) {
    const FieldRow &r = rows[i];
    auto code = code_of(r);
    std::string name(r.name);
    std::string id(r.id);
    std::vector<pvxs::Member> kids;
    switch (code.code) {
    case pvxs::TypeCode::Struct:
    case pvxs::TypeCode::Union:
        for (auto k : members(rows, i)) kids.push_back(member_of(rows, k));
        return pvxs::Member(code, name, id, kids);
    case pvxs::TypeCode::StructA:
    case pvxs::TypeCode::UnionA:
        return pvxs::Member(code, name, id, element_members(rows, i));
    default:
        return pvxs::Member(code, name);
    }
}

namespace {
template <typename T, typename S>
void put_array(pvxs::Value &v, const rust::Vec<S> &src) {
    pvxs::shared_array<T> a(src.size());
    for (size_t k = 0; k < src.size(); k++) a[k] = T(src[k]);
    v.from(pvxs::shared_array<const T>(a.freeze()));
}

void put_text_array(pvxs::Value &v, const rust::Vec<rust::String> &src) {
    pvxs::shared_array<std::string> a(src.size());
    for (size_t k = 0; k < src.size(); k++) a[k] = std::string(src[k]);
    v.from(pvxs::shared_array<const std::string>(a.freeze()));
}
} // namespace

void fill(pvxs::Value &v, const rust::Vec<FieldRow> &rows, size_t i) {
    const FieldRow &r = rows[i];
    using C = pvxs::TypeCode;
    switch (v.type().code) {
    case C::Bool: v.from(r.b); break;
    case C::Int8: case C::Int16: case C::Int32: case C::Int64: v.from(r.i); break;
    case C::UInt8: case C::UInt16: case C::UInt32: case C::UInt64: v.from(r.u); break;
    case C::Float32: case C::Float64: v.from(r.f); break;
    case C::String: v.from(std::string(r.s)); break;
    case C::BoolA: put_array<bool>(v, r.ab); break;
    case C::Int8A: put_array<int8_t>(v, r.ai); break;
    case C::Int16A: put_array<int16_t>(v, r.ai); break;
    case C::Int32A: put_array<int32_t>(v, r.ai); break;
    case C::Int64A: put_array<int64_t>(v, r.ai); break;
    case C::UInt8A: put_array<uint8_t>(v, r.au); break;
    case C::UInt16A: put_array<uint16_t>(v, r.au); break;
    case C::UInt32A: put_array<uint32_t>(v, r.au); break;
    case C::UInt64A: put_array<uint64_t>(v, r.au); break;
    case C::Float32A: put_array<float>(v, r.af); break;
    case C::Float64A: put_array<double>(v, r.af); break;
    case C::StringA: put_text_array(v, r.as_); break;
    case C::Struct:
        for (auto k : members(rows, i)) {
            auto m = v[std::string(rows[k].name)];
            if (m.valid()) fill(m, rows, k);
        }
        break;
    case C::Union: {
        auto ks = members(rows, i);
        if (!ks.empty()) {
            auto m = v["->" + std::string(rows[ks[0]].name)];
            if (m.valid()) fill(m, rows, ks[0]);
        }
        break;
    }
    case C::Any: {
        auto ks = members(rows, i);
        if (!ks.empty()) v.from(value_of(rows, ks[0]));
        break;
    }
    case C::StructA:
    case C::UnionA:
    case C::AnyA: {
        auto ks = members(rows, i);
        pvxs::shared_array<pvxs::Value> a(ks.size());
        for (size_t n = 0; n < ks.size(); n++) {
            a[n] = v.allocMember();
            if (v.type().code == C::AnyA) {
                // an element of any[] is itself an `any` row; its value is its child
                auto inner = members(rows, ks[n]);
                if (!inner.empty()) a[n].from(value_of(rows, inner[0]));
            } else {
                fill(a[n], rows, ks[n]);
            }
        }
        v.from(pvxs::shared_array<const pvxs::Value>(a.freeze()));
        break;
    }
    default:
        break;
    }
}

namespace {
// The n-th element of a set's array, whichever family it was sent as.
template <typename T> T element(const FieldSet &s, size_t n) {
    switch (s.kind) {
    case K_BOOL_A: return T(s.ab[n]);
    case K_INT_A: return T(s.ai[n]);
    case K_UINT_A: return T(s.au[n]);
    default: return T(s.af[n]);
    }
}

size_t set_len(const FieldSet &s) {
    switch (s.kind) {
    case K_BOOL_A: return s.ab.size();
    case K_INT_A: return s.ai.size();
    case K_UINT_A: return s.au.size();
    case K_FLOAT_A: return s.af.size();
    case K_STRING_A: return s.as_.size();
    default: return 0;
    }
}

// The range of an integer field's scalar type; false for any other type.
bool int_range(pvxs::TypeCode t, long double &lo, long double &hi) {
    using C = pvxs::TypeCode;
    switch (t.scalarOf().code) {
    case C::Int8: lo = INT8_MIN; hi = INT8_MAX; return true;
    case C::Int16: lo = INT16_MIN; hi = INT16_MAX; return true;
    case C::Int32: lo = INT32_MIN; hi = INT32_MAX; return true;
    case C::Int64: lo = INT64_MIN; hi = INT64_MAX; return true;
    case C::UInt8: lo = 0; hi = UINT8_MAX; return true;
    case C::UInt16: lo = 0; hi = UINT16_MAX; return true;
    case C::UInt32: lo = 0; hi = UINT32_MAX; return true;
    case C::UInt64: lo = 0; hi = UINT64_MAX; return true;
    default: return false;
    }
}

// Throw unless `x` (an int64, a uint64 or a double, as `family` says) is a
// whole number the integer field `t` holds exactly: PVXS would otherwise
// cast it (300 into an int8 is 44, -1 into a uint64 is 2^64-1, 3.7 is 3).
// long double holds every int64 and uint64 exactly on x86_64 and aarch64.
void check_fits(pvxs::TypeCode t, uint8_t family, int64_t i, uint64_t u, double d,
                const std::string &at) {
    long double lo, hi;
    if (!int_range(t, lo, hi)) return;
    long double x;
    std::string shown;
    switch (family) {
    case K_INT: case K_INT_A: x = i; shown = std::to_string(i); break;
    case K_UINT: case K_UINT_A: x = u; shown = std::to_string(u); break;
    case K_FLOAT: case K_FLOAT_A: {
        std::ostringstream o;
        o << d;
        shown = o.str();
        if (!std::isfinite(d) || std::trunc(d) != d)
            throw std::runtime_error(at + "takes whole numbers (" + name_of(t.scalarOf()) +
                                     "), not " + shown);
        x = d;
        break;
    }
    default: return;
    }
    if (x < lo || x > hi) {
        std::ostringstream o;
        o << at << "takes " << name_of(t.scalarOf()) << " values from " << (long long)lo
          << " to " << (unsigned long long)hi << ", not " << shown;
        throw std::runtime_error(o.str());
    }
}

template <typename T> void set_array(pvxs::Value &f, const FieldSet &s) {
    pvxs::shared_array<T> a(set_len(s));
    auto t = f.type();
    for (size_t n = 0; n < a.size(); n++) {
        int64_t i = s.kind == K_INT_A ? s.ai[n] : 0;
        uint64_t u = s.kind == K_UINT_A ? s.au[n] : 0;
        double d = s.kind == K_FLOAT_A ? s.af[n] : 0;
        if (s.kind != K_BOOL_A) check_fits(t, s.kind, i, u, d, "[" + std::to_string(n) + "] ");
        a[n] = element<T>(s, n);
    }
    f.from(pvxs::shared_array<const T>(a.freeze()));
}

void set_field(pvxs::Value &f, const FieldSet &s) {
    using C = pvxs::TypeCode;
    auto t = f.type();
    bool text = s.kind == K_STRING || s.kind == K_STRING_A;
    bool array = s.kind >= K_BOOL_A && s.kind <= K_STRING_A;
    if (t.kind() == pvxs::Kind::Compound)
        throw std::runtime_error("is a structure, not a value");
    if (array != t.isarray())
        throw std::runtime_error(array ? "takes one value, not an array"
                                       : "takes an array, not one value");
    if (text != (t.kind() == pvxs::Kind::String))
        throw std::runtime_error(text ? "takes a number, not text" : "takes text, not a number");
    if (!array) check_fits(t, s.kind, s.i, s.u, s.f, "");
    switch (s.kind) {
    case K_BOOL: f.from(s.b); break;
    case K_INT: f.from(s.i); break;
    case K_UINT: f.from(s.u); break;
    case K_FLOAT: f.from(s.f); break;
    case K_STRING: f.from(std::string(s.s)); break;
    case K_STRING_A: {
        pvxs::shared_array<std::string> a(s.as_.size());
        for (size_t n = 0; n < a.size(); n++) a[n] = std::string(s.as_[n]);
        f.from(pvxs::shared_array<const std::string>(a.freeze()));
        break;
    }
    default:
        switch (t.code) {
        case C::BoolA: set_array<bool>(f, s); break;
        case C::Int8A: set_array<int8_t>(f, s); break;
        case C::Int16A: set_array<int16_t>(f, s); break;
        case C::Int32A: set_array<int32_t>(f, s); break;
        case C::Int64A: set_array<int64_t>(f, s); break;
        case C::UInt8A: set_array<uint8_t>(f, s); break;
        case C::UInt16A: set_array<uint16_t>(f, s); break;
        case C::UInt32A: set_array<uint32_t>(f, s); break;
        case C::UInt64A: set_array<uint64_t>(f, s); break;
        case C::Float32A: set_array<float>(f, s); break;
        default: set_array<double>(f, s); break;
        }
    }
}
} // namespace

void apply_sets(pvxs::Value &top, const rust::Vec<FieldSet> &sets) {
    for (auto &s : sets) {
        std::string path(s.path);
        pvxs::Value f = path.empty() ? top : top[path];
        if (!f.valid()) throw std::runtime_error("no field '" + path + "'");
        try {
            set_field(f, s);
        } catch (const std::exception &e) {
            throw std::runtime_error("field '" + path + "' " + e.what());
        }
        f.mark();
    }
}

pvxs::Value value_of(const rust::Vec<FieldRow> &rows, size_t i) {
    const FieldRow &r = rows[i];
    auto code = code_of(r);
    pvxs::Value v;
    switch (code.code) {
    case pvxs::TypeCode::Struct:
    case pvxs::TypeCode::Union: {
        std::vector<pvxs::Member> kids;
        for (auto k : members(rows, i)) kids.push_back(member_of(rows, k));
        v = pvxs::TypeDef(code, std::string(r.id), kids).create();
        break;
    }
    case pvxs::TypeCode::StructA:
    case pvxs::TypeCode::UnionA: {
        // TypeDef makes only a struct, a union or a scalar at the top: hold
        // the array as the one member of a struct
        std::vector<pvxs::Member> one{
            pvxs::Member(code, "x", std::string(r.id), element_members(rows, i))};
        v = pvxs::TypeDef(pvxs::TypeCode::Struct, std::string(), one).create()["x"];
        break;
    }
    default:
        v = pvxs::TypeDef(code).create();
        break;
    }
    fill(v, rows, i);
    return v;
}

} // namespace rows

void shared_pv_post_sets(SharedPVWrapper &pv, const rust::Vec<FieldSet> &sets) {
    try {
        auto v = pv.raw().fetch().cloneEmpty();
        rows::apply_sets(v, sets);
        pv.raw().post(v);
    } catch (const std::exception &e) {
        throw PvxsError(std::string("post: ") + e.what());
    }
}

void shared_pv_on_rpc(SharedPVWrapper &pv, rust::Box<RpcHandler> handler) {
    auto h = std::make_shared<rust::Box<RpcHandler>>(std::move(handler));
    // a PV must be open to be found; an RPC-only PV holds an empty structure
    if (!pv.raw().isOpen())
        pv.raw().open(pvxs::TypeDef(pvxs::TypeCode::Struct, std::string(), {}).create());
    pv.raw().onRPC([h](pvxs::server::SharedPV &, std::unique_ptr<pvxs::server::ExecOp> &&op,
                       pvxs::Value &&arg) {
        // the handler may take its time: run it off pvxs's worker so the
        // server keeps answering everything else
        std::shared_ptr<pvxs::server::ExecOp> shared(std::move(op));
        std::thread([h, shared, arg]() {
            try {
                rust::Vec<FieldRow> request;
                rows::walk(arg, "", 0, request, false);
                auto reply = rpc_handler_call(**h, std::move(request));
                // no rows, or a null (an echo of a call with no
                // arguments): an empty reply
                if (reply.empty() || reply[0].kind == rows::K_NULL)
                    shared->reply();
                else
                    shared->reply(rows::value_of(reply, 0));
            } catch (const std::exception &e) {
                shared->error(e.what());
            }
        }).detach();
    });
}

std::unique_ptr<ServerWrapper> server_create_isolated_on(uint16_t tcp_port) {
    try {
        auto config = pvxs::server::Config::isolated();
        config.tcp_port = tcp_port;
        return std::make_unique<ServerWrapper>(config.build());
    } catch (const std::exception &e) {
        throw PvxsError(std::string("Error creating isolated server: ") + e.what());
    }
}

void shared_pv_open_rows(SharedPVWrapper &pv, const rust::Vec<FieldRow> &rows) {
    if (rows.empty()) throw PvxsError("open_rows: no rows");
    try {
        pv.raw().open(rows::value_of(rows, 0));
    } catch (const std::exception &e) {
        throw PvxsError(std::string("open_rows: ") + e.what());
    }
}

} // namespace pvxs_wrapper
