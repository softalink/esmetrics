// Prints "<dir>\t<file>\t<TestName>\t<hash>" for every Test function of the package directories given as arguments.
//
// The hash covers the tokens of the parameters and the body, so neither comments nor whitespace outside of literals change it.
// Files for all the build tags are included. Helpers called by the test aren't.
package main

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"go/ast"
	"go/parser"
	"go/scanner"
	"go/token"
	"log"
	"os"
	"path/filepath"
	"regexp"
)

var testName = regexp.MustCompile(`^Test\w+$`)

func main() {
	log.SetFlags(0)
	for _, dir := range os.Args[1:] {
		paths, err := filepath.Glob(filepath.Join(dir, "*_test.go"))
		if err != nil {
			log.Fatal(err)
		}
		for _, path := range paths {
			printTests(dir, path)
		}
	}
}

func printTests(dir, path string) {
	src, err := os.ReadFile(path)
	if err != nil {
		log.Fatal(err)
	}
	fset := token.NewFileSet()
	f, err := parser.ParseFile(fset, path, src, parser.SkipObjectResolution)
	if err != nil {
		log.Fatal(err)
	}
	for _, decl := range f.Decls {
		fn, ok := decl.(*ast.FuncDecl)
		if !ok || fn.Recv != nil || !testName.MatchString(fn.Name.Name) || fn.Name.Name == "TestMain" {
			continue
		}
		body := src[fset.Position(fn.Type.Params.Pos()).Offset:fset.Position(fn.End()).Offset]
		fmt.Printf("%s\t%s\t%s\t%x\n", dir, filepath.Base(path), fn.Name.Name, hash(body))
	}
}

func hash(src []byte) []byte {
	var s scanner.Scanner
	fset := token.NewFileSet()
	s.Init(fset.AddFile("", fset.Base(), len(src)), src, nil, 0)
	var b bytes.Buffer
	for {
		_, tok, lit := s.Scan()
		if tok == token.EOF {
			break
		}
		if tok == token.SEMICOLON {
			// The scanner adds it at line ends.
			lit = ";"
		}
		fmt.Fprintf(&b, "%d %q\n", tok, lit)
	}
	sum := sha256.Sum256(b.Bytes())
	return sum[:6]
}
