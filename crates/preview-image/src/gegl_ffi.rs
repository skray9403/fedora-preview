//! Minimal C FFI bridge to `libgegl-0.4` for executing non-destructive [`EditGraph`]
//! pipelines on demand (full-resolution export without intermediate bitmap copies).

use std::ffi::{CString, c_char, c_double, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Once;

use crate::graph::{EditGraph, GeglProp};

static GEGL_INIT: Once = Once::new();

#[link(name = "gegl-0.4")]
unsafe extern "C" {
    fn gegl_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
    fn gegl_node_new() -> *mut c_void;
    fn gegl_node_new_child(parent: *mut c_void, first_property_name: *const c_char, ...) -> *mut c_void;
    fn gegl_node_set(node: *mut c_void, first_property_name: *const c_char, ...);
    fn gegl_node_link(source: *mut c_void, sink: *mut c_void) -> c_int;
    fn gegl_node_process(sink_node: *mut c_void);
    fn g_object_unref(object: *mut c_void);
}

fn ensure_gegl_init() {
    GEGL_INIT.call_once(|| unsafe {
        gegl_init(ptr::null_mut(), ptr::null_mut());
    });
}

/// Execute `graph` from `src_path` to `dst_path` using GEGL's on-demand tile engine.
pub fn run_gegl_pipeline(
    graph: &EditGraph,
    src_path: &Path,
    dst_path: &Path,
) -> Result<(), String> {
    ensure_gegl_init();

    let src_c = path_to_cstring(src_path)?;
    let dst_c = path_to_cstring(dst_path)?;
    let k_op = CString::new("operation").unwrap();
    let k_path = CString::new("path").unwrap();
    let op_load = CString::new("gegl:load").unwrap();
    let op_save = CString::new("gegl:save").unwrap();

    unsafe {
        let root = gegl_node_new();
        if root.is_null() {
            return Err("gegl_node_new returned null".to_string());
        }

        let load_node = gegl_node_new_child(
            root,
            k_op.as_ptr(),
            op_load.as_ptr(),
            k_path.as_ptr(),
            src_c.as_ptr(),
            ptr::null::<c_char>(),
        );
        let mut prev = load_node;

        for spec in graph.to_gegl_chain() {
            let op_name = CString::new(spec.operation).map_err(|e| e.to_string())?;
            let node = gegl_node_new_child(
                root,
                k_op.as_ptr(),
                op_name.as_ptr(),
                ptr::null::<c_char>(),
            );
            for (prop_name, val) in spec.properties {
                let prop_c = CString::new(prop_name).map_err(|e| e.to_string())?;
                match val {
                    GeglProp::F64(v) => gegl_node_set(
                        node,
                        prop_c.as_ptr(),
                        v as c_double,
                        ptr::null::<c_char>(),
                    ),
                    GeglProp::I32(v) => gegl_node_set(
                        node,
                        prop_c.as_ptr(),
                        v as c_int,
                        ptr::null::<c_char>(),
                    ),
                }
            }
            gegl_node_link(prev, node);
            prev = node;
        }

        let save_node = gegl_node_new_child(
            root,
            k_op.as_ptr(),
            op_save.as_ptr(),
            k_path.as_ptr(),
            dst_c.as_ptr(),
            ptr::null::<c_char>(),
        );
        gegl_node_link(prev, save_node);
        gegl_node_process(save_node);
        g_object_unref(root);
    }

    Ok(())
}

fn path_to_cstring(p: &Path) -> Result<CString, String> {
    let s = p
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 path: {}", p.display()))?;
    CString::new(s).map_err(|e| e.to_string())
}
