// Command linkcheck verifies that Go can link every exported cgo operation.
package main

import (
	fastcq "github.com/bastet-cat/FastCQ/bindings/go"
)

var cgoExports = []any{
	fastcq.Open,
	(*fastcq.Client).Close,
	(*fastcq.Client).IndexWorktree,
	(*fastcq.Client).WatchWorktree,
	(*fastcq.Client).FindSymbol,
	(*fastcq.Client).GetCurrentAST,
	(*fastcq.Watcher).Stop,
}

func main() {
	for _, exported := range cgoExports {
		if exported == nil {
			panic("missing FastCQ cgo export")
		}
	}
}
