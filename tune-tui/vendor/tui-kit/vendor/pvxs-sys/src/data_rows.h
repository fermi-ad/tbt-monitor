// SPDX-License-Identifier: MPL-2.0
// data_rows.h - any pvxs::Value to pre-order FieldRows and back (tui-kit).
//
// Rows: the parent before its members; a member is one level deeper. A
// structure's fields, a union's selected member (or, for a type walk, every
// choice), an `any`'s value, and the elements of a structure/union/any
// array (named "") are the rows after their parent. One row carries a whole
// scalar array.
#pragma once
#include "wrapper.h"
#include "pvxs-sys/src/bridge.rs.h"
#include <string>

namespace pvxs_wrapper {
namespace rows {

// FieldRow::kind codes (the bridge's contract, mirrored in data.rs).
enum Kind : uint8_t {
    K_NULL = 0, K_BOOL = 1, K_INT = 2, K_UINT = 3, K_FLOAT = 4, K_STRING = 5,
    K_STRUCT = 6, K_UNION = 7, K_ANY = 8,
    K_BOOL_A = 9, K_INT_A = 10, K_UINT_A = 11, K_FLOAT_A = 12, K_STRING_A = 13,
    K_STRUCT_A = 14, K_UNION_A = 15, K_ANY_A = 16,
};

inline uint8_t kind_of(pvxs::TypeCode t) {
    using C = pvxs::TypeCode;
    switch (t.code) {
    case C::Bool: return K_BOOL;
    case C::Int8: case C::Int16: case C::Int32: case C::Int64: return K_INT;
    case C::UInt8: case C::UInt16: case C::UInt32: case C::UInt64: return K_UINT;
    case C::Float32: case C::Float64: return K_FLOAT;
    case C::String: return K_STRING;
    case C::Struct: return K_STRUCT;
    case C::Union: return K_UNION;
    case C::Any: return K_ANY;
    case C::BoolA: return K_BOOL_A;
    case C::Int8A: case C::Int16A: case C::Int32A: case C::Int64A: return K_INT_A;
    case C::UInt8A: case C::UInt16A: case C::UInt32A: case C::UInt64A: return K_UINT_A;
    case C::Float32A: case C::Float64A: return K_FLOAT_A;
    case C::StringA: return K_STRING_A;
    case C::StructA: return K_STRUCT_A;
    case C::UnionA: return K_UNION_A;
    case C::AnyA: return K_ANY_A;
    default: return K_NULL;
    }
}

// The TypeCode a row names ("int16_t", "double[]", "struct"), or one from its
// kind when the name is unknown.
inline pvxs::TypeCode code_of(const FieldRow &r) {
    using C = pvxs::TypeCode;
    std::string n(r.type_name);
    static const std::pair<const char *, C::code_t> names[] = {
        {"bool", C::Bool}, {"int8_t", C::Int8}, {"int16_t", C::Int16},
        {"int32_t", C::Int32}, {"int64_t", C::Int64}, {"uint8_t", C::UInt8},
        {"uint16_t", C::UInt16}, {"uint32_t", C::UInt32}, {"uint64_t", C::UInt64},
        {"float", C::Float32}, {"double", C::Float64}, {"string", C::String},
        {"bool[]", C::BoolA}, {"int8_t[]", C::Int8A}, {"int16_t[]", C::Int16A},
        {"int32_t[]", C::Int32A}, {"int64_t[]", C::Int64A}, {"uint8_t[]", C::UInt8A},
        {"uint16_t[]", C::UInt16A}, {"uint32_t[]", C::UInt32A},
        {"uint64_t[]", C::UInt64A}, {"float[]", C::Float32A},
        {"double[]", C::Float64A}, {"string[]", C::StringA},
        {"struct", C::Struct}, {"union", C::Union}, {"any", C::Any},
        {"struct[]", C::StructA}, {"union[]", C::UnionA}, {"any[]", C::AnyA},
    };
    for (auto &p : names)
        if (n == p.first) return pvxs::TypeCode(p.second);
    switch (r.kind) {
    case K_BOOL: return C::Bool;
    case K_INT: return C::Int64;
    case K_UINT: return C::UInt64;
    case K_FLOAT: return C::Float64;
    case K_STRING: return C::String;
    case K_STRUCT: return C::Struct;
    case K_UNION: return C::Union;
    case K_ANY: return C::Any;
    case K_BOOL_A: return C::BoolA;
    case K_INT_A: return C::Int64A;
    case K_UINT_A: return C::UInt64A;
    case K_FLOAT_A: return C::Float64A;
    case K_STRING_A: return C::StringA;
    case K_STRUCT_A: return C::StructA;
    case K_UNION_A: return C::UnionA;
    case K_ANY_A: return C::AnyA;
    default: return C::Null;
    }
}

// The TypeCode name rows use (PVXS's own, e.g. "int16_t[]", "struct").
inline std::string name_of(pvxs::TypeCode t) {
    switch (t.code) {
    case pvxs::TypeCode::Struct: return "struct";
    case pvxs::TypeCode::Union: return "union";
    case pvxs::TypeCode::Any: return "any";
    case pvxs::TypeCode::StructA: return "struct[]";
    case pvxs::TypeCode::UnionA: return "union[]";
    case pvxs::TypeCode::AnyA: return "any[]";
    default: return t.name();
    }
}

inline rust::String text(const std::string &s) { return rust::String::lossy(s); }

// Walk `v` into `out`. `type_only`: an info walk (every union choice, one
// prototype element for a structure/union array, no data needed).
// `marked_only`: leave out structure fields that a pvRequest did not select
// (nothing in them marked).
void walk(const pvxs::Value &v, const std::string &name, uint32_t depth,
          rust::Vec<FieldRow> &out, bool type_only, bool marked_only = false);

// Index just past the subtree rooted at rows[i].
size_t subtree_end(const rust::Vec<FieldRow> &rows, size_t i);

// Indices of the direct members of rows[i].
std::vector<size_t> members(const rust::Vec<FieldRow> &rows, size_t i);

// A pvxs::Member (type) for the subtree rooted at rows[i].
pvxs::Member member_of(const rust::Vec<FieldRow> &rows, size_t i);

// A Value of the subtree's type holding the subtree's data.
pvxs::Value value_of(const rust::Vec<FieldRow> &rows, size_t i);

// Write the data of the subtree rooted at rows[i] into `v` (of its type).
void fill(pvxs::Value &v, const rust::Vec<FieldRow> &rows, size_t i);

// Set each field a FieldSet names (dotted path from `top`) and mark it.
// Throws "no field '<path>'" for an unknown path and "field '<path>': ..."
// for a value the field cannot take (text into a number, ...).
void apply_sets(pvxs::Value &top, const rust::Vec<FieldSet> &sets);

} // namespace rows
} // namespace pvxs_wrapper
