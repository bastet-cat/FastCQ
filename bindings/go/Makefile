.PHONY: native build clean

native:
	bash ../../scripts/build-go-native.sh

build: native
	CGO_LDFLAGS_ALLOW='-Wl,-rpath,@loader_path' go build ./...
	mkdir -p dist/fastcq-git
	CGO_LDFLAGS_ALLOW='-Wl,-rpath,@loader_path' go build -o dist/fastcq-git/fastcq-git ./cmd/fastcq-git
	cp lib/$(shell go env GOOS)_$(shell go env GOARCH)/* dist/fastcq-git/

clean:
	rm -rf lib
